"""隔离的隐藏 Tauri WKWebView 面板对照。只使用公开样本和本地 stdio，不发送模型请求。"""

import argparse
from contextlib import contextmanager
import json
import shutil
import struct
import sys
import time

from webview import CONTEXT, ROOT, RUNNER, WebView

sys.path[:0] = [str(ROOT / "rs/tests" / name) for name in ("compare", "compare/fixtures", "macos/matrix")]
from electron import model_id
from evidence import ENTRY, IDS, REFERENCE, RESULTS, prepare, require, snapshot
from sample import FLASH, MODELS, TOPICS
from web_mcp import find, inspect, press, servers, wait_for

PURPOSE = "panels"
APP = "tauri://localhost"
DIALOG = '[role=dialog][data-state=open]'
CHAT = ".composer-tiptap"
TOPIC = '[data-ui~="chat.topic-list"] [role=option]'
SETTINGS = '[data-ui~="settings.view"]'
PICKER = 'button[aria-label="已选模型"]'
MODEL_LIST = '.model-picker[data-state=open]'
OPTION = MODEL_LIST + " [data-model-selector-option]"
MODEL_QUERY = MODEL_LIST + " input[placeholder]"
SPEED = 'button[aria-label="响应设置"]'
SPEED_PANEL = '.model-speed-popover[data-state=open]'
SLIDER = SPEED_PANEL + ' [role=slider][aria-label="强度"]'
SEARCH = DIALOG + ' input[role=combobox]'
ASTRA = next(row for row in MODELS if row["id"] == "router-astra")
QUICK = "#mcp-quick-create-form"
FORM = "#mcp-settings-form"
SERVICE = "数学工具"
SCRIPT = ROOT / "rs/tests/compare/fixtures/mcp-math.py"
COMMAND = "/usr/bin/python3"
ARGS = ["-B", str(SCRIPT)]
PLAN = {item["slug"]: item for item in json.loads((REFERENCE / "states.json").read_text())
        if item["group"] in ("助手与话题", "模型选择", "设置") or item["slug"].startswith("empty-")}


def q(value):
    return json.dumps(value, ensure_ascii=False)


def node(css):
    return "document.querySelector(" + q(css) + ")"


def hit(view, label, scope="button"):
    press(view, find(label, scope), timeout=5)


def push(view, css):
    press(view, node(css), timeout=5)


def key(view, target, name):
    event = q(dict(key=name, code=name, bubbles=True, cancelable=True, composed=True))
    return view.js("(()=>{const e=" + target + ";e.focus();for(const t of ['keydown','keyup'])"
                   "e.dispatchEvent(new KeyboardEvent(t," + event + "));return true})()")


def enter(view, css, value):
    view.wait("!!" + node(css))
    require(view.text(value, css), "未能输入 " + css)
    view.wait(node(css) + "?.value===" + q(value))


def has(view, css, text):
    view.wait(node(css) + "?.innerText.includes(" + q(text) + ")", timeout=6)


def assert_hidden(view):
    require(view.js("document.hidden && location.origin===" + q(APP)), "测试页未处于本机隐藏窗口")


@contextmanager
def isolated(theme):
    profile = None
    def setup(folder):
        nonlocal profile
        profile = folder
        prepare(profile, theme)

    try:
        with WebView(PURPOSE, setup=setup, port=None) as view:
            assert_hidden(view)
            view.resize(1160, 780)
            view.wait("document.querySelectorAll('.katex').length===3 && !!" + node(CHAT))
            has(view, PICKER, FLASH["name"])
            require(snapshot(view.profile / "neutron.sqlite3")["topic"] == IDS["math"], "初始话题不符")
            yield view
            require(inspect(view, "SELECT count(*) FROM message") == [(120,)], "原始消息数量发生变化")
            require(inspect(view, "SELECT count(*) FROM assistant") == [(2,)], "助手列表发生变化")
    finally:
        if (profile and profile.parent == CONTEXT and profile.name.startswith("renderer-probe-panels-")
                and profile.resolve() == profile and profile.is_dir()):
            shutil.rmtree(profile)


# 同时记录目标和仍存在的关闭层。隐藏网页的动画可能一直停在初始帧。
OBSERVE = """
(() => {
 const describe = e => {
   const r=e.getBoundingClientRect(), s=getComputedStyle(e);
   let opacity=1;
   for(let parent=e;parent;parent=parent.parentElement) opacity*=Number(getComputedStyle(parent).opacity);
   const center=document.elementFromPoint(r.x+r.width/2,r.y+r.height/2);
   const clipped=[];
   for(let parent=e.parentElement;parent;parent=parent.parentElement){
     const p=getComputedStyle(parent), box=parent.getBoundingClientRect();
     if(p.overflowY!=='visible'&&(box.top>=r.bottom||box.bottom<=r.top||!box.height))
       clipped.push({slot:parent.dataset.slot,height:box.height});
   }
   return {role:e.getAttribute("role"),state:e.dataset.state,opacity,visibility:s.visibility,clipped,
     xywh:[r.x,r.y,r.width,r.height],overflow:e.scrollWidth-e.clientWidth,
     centerHit:!!center&&e.contains(center),animations:e.getAnimations().map(a=>
       ({name:a.animationName||a.transitionProperty,ms:a.currentTime,state:a.playState}))};
 };
 const target=document.querySelector(%s);
 return {viewport:[innerWidth,innerHeight],scale:devicePixelRatio,hidden:document.hidden,
   theme:document.body.classList.contains('dark')?'dark':'light',timeline:document.timeline.currentTime,ms:performance.now(),
   target:target&&describe(target),focus:document.activeElement?.getAttribute('aria-label')||document.activeElement?.tagName,
   closed:[...document.querySelectorAll('[data-state=closed]:is([role=dialog],[role=menu],[role=listbox])')]
     .filter(n=>n.getClientRects().length).map(describe)};
})()
""".replace("\n", " ")

# 同步检查关闭态、遮罩与实际可命中的控件，避免把 data-state 的切换误认为退场完成。
LAYERS = """
(() => {
 const button=document.querySelector('button[aria-label="打开全局搜索"],[data-ui~="settings.view"] button');
 const point=button?.getBoundingClientRect();
 const hit=point&&document.elementFromPoint(point.x+point.width/2,point.y+point.height/2);
 const all=[...document.querySelectorAll('[data-state]:is([role=dialog],[role=menu],[role=listbox]),[data-slot=dialog-overlay]')];
 return {at:performance.now(),timeline:document.timeline.currentTime,hidden:document.hidden,
   bodyPointer:getComputedStyle(document.body).pointerEvents,control:button?.ariaLabel||button?.innerText,
   controlHit:!!button&&!!hit&&button.contains(hit),focus:document.activeElement?.ariaLabel||document.activeElement?.tagName,
   picker:document.querySelector('button[aria-label=已选模型]')?.ariaExpanded,
   speed:document.querySelector('button[aria-label=响应设置]')?.ariaExpanded,
   layers:all.filter(e=>e.getClientRects().length).map(e=>{
     const s=getComputedStyle(e);
     const r=e.getBoundingClientRect();
     const top=document.elementFromPoint(r.x+r.width/2,r.y+r.height/2);
     return {slot:e.dataset.slot,role:e.role,state:e.dataset.state,opacity:Number(s.opacity),pointer:s.pointerEvents,
       centerHit:!!top&&e.contains(top),visibility:s.visibility,
       panel:e.matches('.model-picker')?'models':e.matches('.model-speed-popover')?'speed':e.dataset.ui,
       scale:s.scale,animations:e.getAnimations().map(a=>({name:a.animationName||a.transitionProperty,
       time:a.currentTime,progress:a.effect?.getComputedTiming().progress,duration:a.effect?.getTiming().duration}))}
   })};
})()
""".replace("\n", " ")


class Panels:
    def __init__(self, view, out, build, theme, motion=False):
        self.view, self.out, self.build, self.theme = view, out, build, theme
        self.motion = motion
        self.db = view.profile / "neutron.sqlite3"

    def close(self, name, action):
        v = self.view
        if not self.motion:
            action()
            return
        frames = [v.js(LAYERS)]
        action()
        for delay in (0, .35, 1.2):
            time.sleep(delay)
            assert_hidden(v)
            frames.append(v.js(LAYERS))
        folder = self.out / "motion"
        folder.mkdir(exist_ok=True)
        stem = f"{name}-{self.theme}-close"
        image = v.capture(stem)
        shutil.copyfile(image, folder / image.name)
        data = dict(entry=ENTRY, pid=v.proc.pid, build=self.build, hidden=True, signed=False,
                    theme=self.theme, frames=frames)
        (folder / (stem + ".json")).write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
        print(stem, "关闭动作后浮层数", len(frames[-1]["layers"]), "工具栏可命中", frames[-1]["controlHit"], flush=True)

    def shot(self, name, css, *, topic="math", **detail):
        v = self.view
        for width in (1160, 960, 560):
            slug = f"{name}-{self.theme}-{width}"
            if slug not in PLAN:
                continue
            item = PLAN[slug]
            if width != 1160:
                v.resize(*item["viewport"])
            assert_hidden(v)
            v.wait("!!" + node(css) + " && document.fonts.status==='loaded'")
            initial = v.js(OBSERVE % q(css)) if self.motion else None
            time.sleep(.28)
            before = snapshot(self.db)
            observed = v.js(OBSERVE % q(css))
            require(before["topic"] == IDS[topic] and before["preferences"].get("app.zoom_factor") == 1
                    and before["preferences"]["ui.theme_mode"] == observed["theme"] == item["theme"]
                    and observed["viewport"] == item["viewport"] and observed["scale"] == 2,
                    "话题、主题或窗口与清单不符")
            require(RUNNER.stat().st_mtime_ns == self.build, "测试程序已更换")
            shot = v.capture(slug)
            with shot.open("rb") as stream:
                pixels = list(struct.unpack(">II", stream.read(24)[16:24]))
            require(pixels == [2*d for d in item["viewport"]] and snapshot(self.db) == before, "截图期间尺寸或保存状态变化")
            target = observed["target"]
            diagnostic = (not target["centerHit"] or bool(target["clipped"]) or target["opacity"] < .99 or target["visibility"] != "visible" or
                          not all(x > 0 for x in target["xywh"][2:]) or
                          any(layer["opacity"] > 0 for layer in observed["closed"]))
            old = REFERENCE / "old" / (slug + ".json")
            ref = json.loads(old.read_text()) if old.is_file() else None
            if ref:
                require(all(ref[k] == item[k] for k in ("theme", "viewport", "input")) and ref["scale"] == 2,
                        "实际基准条件与清单不同")
            data = dict(slug=slug, title=item["title"], entry=ENTRY, build=self.build, pid=v.proc.pid,
                        signed=False, hidden=True, comparable=False, surface="WKWebView.takeSnapshot",
                        theme=self.theme, viewport=item["viewport"], pixels=pixels, scale=2, input=item["input"],
                        reference=old.with_suffix(".png").name if ref else None, referenceNote=ref.get("note") if ref else None,
                        selection=before, controls=detail, observed=observed, paintDiagnostic=diagnostic,
                        note="隐藏窗口辅助记录。检查透明度、裁切及残留弹层。" if diagnostic else "隐藏窗口辅助记录。")
            if initial:
                data["initial"] = initial
            shutil.copyfile(shot, self.out / shot.name)
            (self.out / (slug + ".json")).write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
            print(slug, "目标透明度", target["opacity"], "残留层", len(observed["closed"]), flush=True)
        if self.view.js("innerWidth") != 1160:
            self.view.resize(1160, 780)

    def topics(self):
        v = self.view
        hit(v, "话题")
        v.wait("!!" + find(TOPICS["math"], TOPIC))

    def home(self):
        v = self.view
        self.topics()
        press(v, find(TOPICS["empty"], TOPIC))
        v.wait("!!" + node(CHAT) + " && !document.querySelector('.message-assistant,.message-user')")
        wait_for(lambda: snapshot(self.db)["topic"] == IDS["empty"])
        self.shot("empty", CHAT, topic="empty", messages=0)
        press(v, find(TOPICS["math"], TOPIC))
        v.wait("document.querySelectorAll('.katex').length===3")
        wait_for(lambda: snapshot(self.db)["topic"] == IDS["math"])
        active = TOPIC + "[aria-selected=true]"
        title = node(active + " [data-resource-list-item-title]")
        require(v.js(title + "?.innerText.trim()==='矩形覆盖'"), "未选中矩形覆盖")
        v.js(title + ".dispatchEvent(new MouseEvent('dblclick',{bubbles:true,cancelable:true,view:window,detail:2,button:0}))")
        field = active + " input"
        v.wait(node(field) + "?.value==='矩形覆盖'")
        self.shot("topic-edit", field, value=v.js(node(field) + ".value"))
        key(v, node(field), "Escape")
        v.wait("!" + node(field))
        push(v, 'button[aria-label="编辑助手: 数学家"]')
        has(v, DIALOG, "编辑助手")
        self.shot("assistant-edit", DIALOG, text=v.js(node(DIALOG) + ".innerText"))
        if self.motion:
            self.close("assistant-edit", lambda: push(v, DIALOG + " [data-slot=dialog-close]"))

    def create(self):
        v = self.view
        v.wait("document.body.innerText.includes('默认助手') && document.body.innerText.includes('数学家')")
        self.shot("assistants", '[data-resource-list-pane]', assistants=["默认助手", "数学家"])
        hit(v, "添加助手")
        hit(v, "新建助手", DIALOG + " [role=option]")
        has(v, DIALOG, "手动创建")
        v.wait("!!" + node(DIALOG + ' input[placeholder="给助手起个名字"]'))
        self.shot("assistant-new", DIALOG, text=v.js(node(DIALOG) + ".innerText"), submitted=False)
        if self.motion:
            self.close("assistant-new", lambda: push(v, DIALOG + " [data-slot=dialog-close]"))

    def search(self):
        v = self.view
        self.topics()
        push(v, 'button[aria-label="打开全局搜索"]')
        v.wait("!!" + node(SEARCH))
        has(v, DIALOG, "矩形覆盖")
        self.shot("search", DIALOG, focused=v.js("document.activeElement===" + node(SEARCH)),
                  text=v.js(node(DIALOG) + ".innerText"))
        for step in ("search-results", "search-empty"):
            value = PLAN[f"{step}-{self.theme}-1160"]["input"]
            enter(v, SEARCH, value)
            if step == "search-results":
                v.wait("!!" + node(DIALOG + ' [aria-label=跳转到消息]'))
                has(v, DIALOG, "最少矩形数")
            else:
                has(v, DIALOG, "无结果")
            self.shot(step, DIALOG, query=value, text=v.js(node(DIALOG) + ".innerText"))
        if self.motion:
            self.close("search", lambda: key(v, node(SEARCH), "Escape"))

    def models(self):
        v = self.view
        self.topics()
        push(v, PICKER)
        options = "[...document.querySelectorAll(" + q(OPTION) + ")]"
        names = options + ".map(e=>e.querySelector('.model-display-name')?.textContent)"
        active = options + ".filter(e=>e.ariaSelected==='true').map(e=>e.querySelector('.model-display-name')?.textContent)"
        v.wait("!!" + node(MODEL_QUERY) + " && " + names + ".includes(" + q(ASTRA["name"]) + ")")
        self.shot("models", MODEL_LIST, options=v.js(names), selected=v.js(active))
        for step in ("models-search", "models-none"):
            text = PLAN[f"{step}-{self.theme}-1160"]["input"]
            enter(v, MODEL_QUERY, text)
            if step == "models-search":
                v.wait(f"{names}.length===2 && {names}.every(n=>n.includes('Astra'))")
            else:
                has(v, MODEL_LIST, "无可用模型")
                v.wait(names + ".length===0")
            self.shot(step, MODEL_LIST, query=text, options=v.js(names), text=v.js(node(MODEL_LIST) + ".innerText"))
        enter(v, MODEL_QUERY, "")
        v.wait(names + ".includes(" + q(FLASH["name"]) + ")")
        multi = MODEL_LIST + " button[aria-label=多选]"
        push(v, multi)
        v.wait(node(multi) + ".ariaPressed==='true'")
        press(v, options + ".find(e=>e.querySelector('.model-display-name')?.textContent===" + q(ASTRA["name"]) + ")")
        v.wait(active + ".length===2")
        selected = v.js(active)
        require(set(selected) == {FLASH["name"], ASTRA["name"]}, "多选结果不匹配")
        self.shot("models-multi", MODEL_LIST, selected=selected, sent=False)
        if self.motion:
            self.close("models", lambda: key(v, node(MODEL_QUERY), "Escape"))

    def speed(self):
        v = self.view
        self.topics()
        push(v, SPEED)
        v.wait("!!" + node(SLIDER))
        levels = v.js(node(SPEED_PANEL) + ".innerText")
        self.shot("models-pro", SPEED_PANEL, text=levels, proAvailable="Pro" in levels,
                  actual=v.js(node(SLIDER) + ".getAttribute('aria-valuetext')"))
        self.close("models-pro", lambda: key(v, node(SLIDER), "Escape"))
        v.wait(node(SPEED) + ".getAttribute('aria-expanded')==='false'")
        push(v, PICKER)
        choice = "[...document.querySelectorAll(" + q(OPTION) + ")].find(e=>e.querySelector('.model-display-name')?.textContent===" + q(ASTRA["name"]) + ")"
        press(v, choice)
        has(v, PICKER, ASTRA["name"])
        wait_for(lambda: snapshot(self.db)["modelId"] == model_id(ASTRA))
        push(v, SPEED)
        v.wait("!!" + node(SLIDER))
        key(v, node(SLIDER), "End")
        v.wait(node(SLIDER) + ".getAttribute('aria-valuetext')==='Pro' && " + node(SPEED) + ".innerText.trim()==='Pro'")
        self.shot("models-astra", SPEED_PANEL, selected=ASTRA["name"], actual="Pro", sent=False)
        if self.motion:
            self.close("models-astra", lambda: key(v, node(SLIDER), "Escape"))
            if v.js(node(SPEED) + ".ariaExpanded==='true'"):
                self.close("models-astra-trigger", lambda: push(v, SPEED))

    def settings(self):
        v = self.view
        self.topics()
        push(v, "button[aria-label=设置]")
        hit(v, "模型服务")
        has(v, SETTINGS, "API 地址")
        self.shot("settings", SETTINGS, page="模型服务")
        require(v.click("OpenRouter"), "未找到 OpenRouter 选项")
        has(v, SETTINGS, FLASH["name"])
        self.shot("settings-provider", SETTINGS, provider="OpenRouter", model=FLASH["name"])
        hit(v, "通用")
        has(v, SETTINGS, "系统代理")
        self.shot("settings-proxy", SETTINGS, mode="系统代理")
        hit(v, "归档")
        has(v, SETTINGS, TOPICS["archive"])
        require(inspect(v, "SELECT archived FROM topic WHERE id=?", (IDS["archive"],)) == [(1,)], "归档状态已变更")
        self.shot("archive", SETTINGS, archived=TOPICS["archive"])
        hit(v, "MCP")
        has(v, SETTINGS, "MCP")
        v.wait("!!" + find("添加"))
        require(not servers(v), "出现已有外部服务")
        self.shot("mcp", SETTINGS, externalServers=0)
        hit(v, "添加")
        hit(v, "快速创建", "[role=menuitem]")
        v.wait("!!" + node(QUICK + " [name=command]"))
        self.shot("mcp-stdio", QUICK, type="stdio")
        trigger = QUICK + " [data-slot=select-trigger]"
        for label, field in (("可流式传输的 HTTP (streamableHttp)", "baseUrl"), ("标准输入 / 输出 (stdio)", "command")):
            push(v, trigger)
            option = find(label, "[role=option]")
            v.wait("!!(" + option + ")")
            key(v, option, "Enter")
            v.wait("!!" + node(QUICK + " [name=" + field + "]"))
            if field == "baseUrl":
                require(v.js(node(QUICK + " [name=baseUrl]") + ".value")== "", "服务地址应为空")
                self.shot("mcp-http", QUICK, type="streamableHttp", address="")
        for field, value in (("name", SERVICE), ("command", COMMAND), ("args", "\n".join(ARGS))):
            enter(v, QUICK + " [name=" + field + "]", value)
        self.close("mcp-stdio", lambda: hit(v, "添加", DIALOG + " button"))
        has(v, SETTINGS, "已禁用")
        v.wait("!!" + node(FORM))
        require(self.server()["enabled"] is False, "新服务在手动启用前已运行")

    def server(self):
        rows = servers(self.view)
        require(len(rows) == 1 and rows[0]["config"]["name"] == SERVICE and
                rows[0]["config"]["endpoint"] == dict(type="stdio", command=COMMAND, args=ARGS),
                "服务配置与公开脚本不符")
        return rows[0]

    def detail(self):
        v = self.view
        active = "[...document.querySelectorAll('button[role=switch]')].find(b=>!b.closest('form,table') && b.getClientRects().length)"
        tools = "[role=radio]"
        toggle = '[aria-label="启用工具: gcd"]'
        timeout = FORM + " input[role=spinbutton]"

        def reopen():
            push(v, "button[aria-label=返回]:has(.lucide-arrow-left)")
            push(v, '[data-slot=mcp-server-row] [title="数学工具"]')
            v.wait("!!" + node(FORM))
            require(v.js(node(FORM + " [name=name]") + ".value") == SERVICE, "重开详情后服务名不符")

        press(v, active)
        has(v, SETTINGS, "已连接")
        has(v, SETTINGS, "资源 (1)")
        hit(v, "工具 (1)", tools)
        push(v, 'button[aria-label="Expand row"]')
        v.wait("!!document.querySelector('[data-schema-property=a]')")
        current = self.server()
        require(current["enabled"] and [(t["name"], t["enabled"]) for t in current["tools"]] == [("gcd", True)],
                "工具列表与算术服务不符")
        self.shot("mcp-tools", '[data-schema-property="a"]', tool="gcd", schema=current["tools"][0]["parameters"])
        push(v, toggle)
        wait_for(lambda: not self.server()["tools"][0]["enabled"])
        v.wait(node(toggle) + "?.getAttribute('aria-checked')==='false'")
        reopen()
        hit(v, "工具 (1)", tools)
        v.wait(node(toggle) + "?.getAttribute('aria-checked')==='false'")
        self.shot("mcp-tool-disabled", toggle, tool="gcd", enabled=False, reopened=True)
        press(v, "[...document.querySelectorAll('[role=radio]')].find(n=>n.innerText.startsWith('资源'))")
        hit(v, "运算次数 (math://stats)")
        selector = "[data-slot=accordion-content] pre"
        v.wait(node(selector) + "?.textContent.includes('completed')")
        counts = json.loads(v.js(node(selector) + ".textContent"))
        require(counts == dict(calls=0, completed=0, cancelled=0), "运算统计与未调用状态不符")
        require(v.js("document.querySelector('[data-slot=accordion-content]').textContent.includes('application/json')"),
                "资源格式不符")
        self.shot("mcp-resource", selector, uri="math://stats", mimeType="application/json", counts=counts)
        hit(v, "通用", tools)
        enter(v, timeout, "3")
        v.js(node(timeout) + ".blur()")
        hit(v, "保存")
        wait_for(lambda: self.server()["config"]["timeoutSecs"] == 3)
        # 保存按钮在请求开始时就禁用，等服务重新连接并报告更新成功。
        v.wait("document.body.innerText.includes('服务器更新成功') && (" + find("保存") + ")?.disabled")
        reopen()
        v.wait(node(timeout) + "?.getAttribute('aria-valuenow')==='3'")
        v.js(node(timeout) + ".scrollIntoView({block:'center',behavior:'instant'})")
        push(v, timeout)
        self.shot("mcp-timeout", timeout, timeout=3, saved=self.server()["config"]["timeoutSecs"], reopened=True)
        press(v, active)
        wait_for(lambda: not self.server()["enabled"])
        has(v, SETTINGS, "已禁用")
        reopen()
        v.wait("(" + active + ")?.getAttribute('aria-checked')==='false'")
        self.shot("mcp-disabled", FORM, enabled=False, reopened=True)


GROUPS = ("home", "create", "search", "models", "speed", "settings")


def layout(view, out, theme, build):
    push(view, "button[aria-label=设置]")
    hit(view, "模型服务")
    has(view, SETTINGS, "API 地址")
    folder = out / "layout"
    folder.mkdir(exist_ok=True)
    observed = []
    for width, height in ((1160, 780), (960, 600), (959, 600), (800, 580), (799, 580), (720, 520), (560, 480)):
        view.resize(width, height)
        time.sleep(.25)
        assert_hidden(view)
        require(RUNNER.stat().st_mtime_ns == build, "测试程序已更换")
        metrics = view.js("""
        (() => {
          const q = s => document.querySelector('[data-ui~="settings.'+s+'"]');
          const pane = q('provider-settings');
          const box = node => {
            const r = node.getBoundingClientRect();
            const center = document.elementFromPoint(r.x + r.width/2, r.y + r.height/2);
            return {x:r.x, width:r.width, right:r.right, height:r.height, y:r.y,
                    hit:!!center && node.contains(center), overflow:node.scrollWidth-node.clientWidth};
          };
          const button = title => [...pane.querySelectorAll('button')].find(n=>n.innerText.trim()===title);
          const list = document.querySelector('aside[data-ui~="settings.provider-list"]');
          const address = pane.querySelector('input[aria-label="API 地址"]');
          return {viewport:[innerWidth,innerHeight], nav:box(q('navigation')), list:box(list),
                  addProvider:box(list.querySelector('[aria-label="添加服务商"]')),
                  detail:box(pane), address:box(address), add:box(button('添加 API 密钥')), sync:box(button('同步模型')),
                  models:[...pane.querySelectorAll('[data-ui~="ui.model-list-row"]')].map(row=>({
                    row:box(row),name:box(row.querySelector('.model-display-name')),settings:box(row.querySelector('button[aria-label=设置]'))
                  }))};
        })()
        """.replace("\n", " "))
        require(metrics["viewport"] == [width, height], "视口尺寸不符")
        metrics["clipped"] = [key for key in ("address", "add", "sync") if metrics[key]["width"] <= 0
                              or metrics[key]["right"] > width + 1 or metrics[key]["x"] < metrics["detail"]["x"]-1
                              or not metrics[key]["hit"]]
        if metrics["list"]["overflow"] > 1 or metrics["addProvider"]["right"] > metrics["list"]["right"] + 1:
            metrics["clipped"].append("addProvider")
        if not metrics["models"] or any(m["row"]["overflow"] > 1 or m["name"]["width"] <= 0 or
                (width < 960 and m["name"]["overflow"] > 1) or m["settings"]["right"] > width + 1
                for m in metrics["models"]):
            metrics["clipped"].append("models")
        print(theme, width, "详情宽", metrics["detail"]["width"], "地址宽", metrics["address"]["width"],
              "越界", metrics["clipped"], flush=True)
        image = view.capture(f"provider-{theme}-{width}")
        shutil.copyfile(image, folder / image.name)
        observed.append(metrics)
    push(view, '[data-testid="provider-list-item-openrouter"]')
    view.wait("!!document.querySelector('aside [data-testid=provider-list-item-openrouter][data-selected=true]')")
    has(view, SETTINGS, FLASH["name"])
    row = '[data-ui~="ui.model-list-row"]:has(.model-display-name[title="' + FLASH["name"] + '"])'
    button = node(row + ' button[aria-label=设置]')
    view.wait("!!" + button)
    target = view.js("(()=>{const b=" + button + ";const r=b.getBoundingClientRect();"
                     "return b.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))})()")
    require(target, "窄窗模型设置按钮被遮挡")
    image = view.capture(f"router-{theme}-560")
    shutil.copyfile(image, folder / image.name)
    press(view, button)
    view.wait("!!" + node(DIALOG))
    dialog = view.js(node(DIALOG) + ".innerText.slice(0,100)")
    require("编辑模型" in dialog and "模型 ID" in dialog, "设置按钮未打开模型详情")
    info = dict(entry=ENTRY, signed=False, hidden=True, build=build, pid=view.proc.pid, theme=theme,
                selected="OpenRouter", opened=dialog, metrics=observed)
    (folder / f"{theme}.json").write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
    return not any(item["clipped"] for item in observed)


def run(theme, group, build, out, motion):
    with isolated(theme) as view:
        panels = Panels(view, out, build, theme, motion)
        getattr(panels, group)()
        if group == "settings":
            panels.detail()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--theme", nargs="+", choices=["light", "dark"], default=["light", "dark"])
    parser.add_argument("--group", nargs="+", choices=GROUPS, default=GROUPS)
    parser.add_argument("--layout", action="store_true", help="检查模型服务页的列宽、模型名与设置按钮")
    parser.add_argument("--motion", action="store_true", help="记录弹层关闭、动画进度与控件命中情况")
    args = parser.parse_args()
    build = RUNNER.stat().st_mtime_ns
    out = RESULTS / f"web-panels-{build}"
    require(out.resolve() == out, "结果目录不能经过链接")
    out.mkdir(parents=True, exist_ok=True)
    print(out, flush=True)
    if args.layout:
        checks = []
        for theme in dict.fromkeys(args.theme):
            with isolated(theme) as view:
                checks.append(layout(view, out, theme, build))
        require(all(checks), "模型服务页存在裁切，请检查 layout 的测量记录和截图。")
        return
    for theme in dict.fromkeys(args.theme):
        for group in dict.fromkeys(args.group):
            require(build == RUNNER.stat().st_mtime_ns, "测试程序已更新")
            print(group, theme, flush=True)
            run(theme, group, build, out, args.motion)


if __name__ == "__main__":
    main()
