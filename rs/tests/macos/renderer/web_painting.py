"""原版绘图工作区。单个隐藏 WKWebView、公开 PNG 和随机回环服务。"""

import base64
from contextlib import closing, contextmanager
from email.parser import BytesParser
from email.policy import default
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import shutil
import sqlite3
import struct
import sys
import threading
import time

from webview import WebView, CONTEXT, ROOT, RUNNER

TESTS = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(TESTS / path) for path in ("compare", "compare/fixtures", "macos/matrix")]
from evidence import prepare, require, IDS

PURPOSE = "painting"
PROVIDER = "local-painting"
MODEL = "gpt-image-1"
PROMPT = "海边的白色灯塔，远处有一条蓝色小船。"
EDIT = "把灯塔的屋顶改为深蓝色。"
ORIGINAL = (ROOT / "build/icons/128x128.png").read_bytes()
EDITED = (ROOT / "build/icon.png").read_bytes()


class Images(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        try:
            require(self.client_address[0] == "127.0.0.1", "请求来源异常")
            require(self.headers.get("Host") == f"127.0.0.1:{self.server.server_port}", "请求目标异常")
            require(not any(k in self.headers for k in ("authorization", "proxy-authorization", "x-api-key", "cookie")),
                    "测试请求不应包含身份信息")
            size = int(self.headers.get("Content-Length", 0))
            require(0 < size <= 8 * 1024 * 1024, "绘图请求长度异常")
            body = self.rfile.read(size)
            reference = None
            if self.path == "/v1/images/generations":
                params = json.loads(body)
                require(params["prompt"] == PROMPT and not self.server.calls, "首轮提示词或调用次数异常")
                image = ORIGINAL
            elif self.path == "/v1/images/edits":
                header = ("Content-Type: " + self.headers["Content-Type"] + "\r\n\r\n").encode()
                form = BytesParser(policy=default).parsebytes(header + body)
                params = {}
                for field in form.iter_parts():
                    key = field.get_param("name", header="content-disposition")
                    value = field.get_payload(decode=True)
                    if key in ("image", "image[]"):
                        require(reference is None, "参考图数量异常")
                        reference = value
                    else:
                        params[key] = value.decode()
                require(reference == ORIGINAL, "上传的参考图与首轮原始字节不符")
                require(params["prompt"] == EDIT and len(self.server.calls) == 1, "编辑指令或调用次数异常")
                image = EDITED
            else:
                raise ValueError("绘图请求路径异常")
            require(params.get("model") == MODEL and int(params.get("n", 1)) == 1, "绘图模型或数量异常")
            self.server.calls.append(dict(path=self.path, model=MODEL, prompt=params["prompt"],
                                          inputBytes=len(reference or b""), outputBytes=len(image)))
            payload = json.dumps(dict(data=[dict(b64_json=base64.b64encode(image).decode())])).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
        except (KeyError, ValueError, TypeError) as exc:
            self.server.errors.append(str(exc))
            self.send_error(400, "Invalid local fixture request")


@contextmanager
def local_provider():
    with ThreadingHTTPServer(("127.0.0.1", 0), Images) as server:
        require(server.server_port != 18936, "端口冲突")
        server.calls, server.errors = [], []
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join()


def settings(server):
    endpoint = f"http://127.0.0.1:{server.server_port}/v1"
    models = [dict(id=f"{PROVIDER}::{model}", name=name, protocol="chat", endpoint=endpoint, model=model,
                   tools=False, vision=model == MODEL, pdf=False, maxToolRounds=8, retries=0)
              for name, model in [("本机对话", "local-chat"), ("本机绘图", MODEL)]]
    return dict(models=models, defaultModel=models[0]["id"], proxy="")


def seed(profile, server):
    prepare(profile, "light")
    config = settings(server)
    with (profile / "settings.json").open("x") as f:
        json.dump(config, f)
    image = config["models"][1]["id"]
    text = config["defaultModel"]
    chat_type = "openai-chat-completions"
    image_types = ["openai-image-generation", "openai-image-edit"]
    endpoints = {kind: dict(baseUrl=config["models"][0]["endpoint"]) for kind in [chat_type, *image_types]}
    provider = dict(id=PROVIDER, name="本机绘图", isEnabled=True, apiKeys=[], defaultChatEndpoint=chat_type,
                    endpointConfigs=endpoints)
    metadata = dict(providers={PROVIDER: provider}, order=[PROVIDER],
                    models={image: dict(endpointTypes=image_types, capabilities=["image-generation", "image-recognition"],
                                        inputModalities=["text", "image"],
                                        outputModalities=["image"], isEnabled=True)})
    with closing(sqlite3.connect(profile / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("UPDATE selection SET topic_id=?", (IDS["empty"],))
        db.execute("UPDATE records SET value=json_set(value,'$.modelId',?) WHERE scope='library' "
                   "AND (key LIKE 'assistant:%' OR key LIKE 'topic:%')", (text,))
        for scope, key, value in [
            ("providers", "metadata", metadata),
            ("preferences", "feature.paintings.default_model_id", image),
            ("preferences", "feature.paintings.default_provider", PROVIDER),
            ("preferences", "topic.naming.enabled", False),
        ]:
            db.execute("INSERT OR REPLACE INTO records VALUES (?,?,?)", (scope, key, json.dumps(value)))


def guard(view, server):
    require(view.js("document.hidden && location.protocol==='tauri:' && location.hostname==='localhost'"),
            "必须是隔离的隐藏工作区")
    require(json.loads((view.profile / "settings.json").read_text()) == settings(server), "本机端点配置已变化")
    require(not server.errors, str(server.errors))


def saved(view):
    path = view.profile / "neutron.sqlite3"
    require(path.resolve() == path and path.stat().st_nlink == 1, "只能读取独立的资料库")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        rows = [json.loads(value) for value, in db.execute("SELECT value FROM records WHERE scope='paintings'")]
        files = dict(db.execute("SELECT id,content FROM file_item"))
    return sorted(rows, key=lambda r: r["orderKey"]), files

EDITOR = "document.querySelector('.composer-tiptap')"
SEND = "document.querySelector('[data-ui~=\"chat.composer.action.send\"]')"
THUMB = 'button[aria-label="选择图片"] img'
ART = '[data-testid="artboard-image-layout"] img'
TEMPLATES = """[...document.querySelectorAll('button[aria-label] img[src*=".webp"]')]"""
READY = "document.querySelector('button[aria-label=新建图片]') && document.querySelector('.composer-tiptap') !== null"


def snap(view, server, name):
    guard(view, server)
    view.capture(name)
    print(name, "已记录", len(server.calls), "次绘图请求", flush=True)


def workspace(view, server):
    guard(view, server)
    # The initial window size follows the display work area.
    view.resize(1160, 780)
    view.wait("document.querySelector('button[aria-label=绘画]') !== null")
    if not view.js("!!document.querySelector('button[aria-label=新建图片]')"):
        require(view.click("绘画"), "未找到绘图入口")
    view.wait("!!document.querySelector('button[aria-label=新建图片]')")
    require(view.js("[innerWidth,innerHeight]") == [1160, 780], "窗口尺寸不符")


def new_draft(view):
    require(view.click("新建图片"), "未找到新建按钮")
    view.wait(READY)
    view.wait(TEMPLATES + ".some(i=>i.complete && i.naturalWidth>0)")


def choose_template(view, server):
    view.wait(READY)
    view.wait(TEMPLATES + ".length===25 && " + TEMPLATES + ".every(i=>i.complete && i.naturalWidth>0)")
    require("本机绘图" in view.js("document.body.innerText"), "没有选择本机绘图模型")
    label = view.js(TEMPLATES + """.map(i=>i.closest('button')).find(b=>{
        const r=b.getBoundingClientRect();return !b.closest('[aria-hidden=true]') &&
        b.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))})?.getAttribute('aria-label')""".replace("\n", " "))
    require(label and not server.calls, "模板尚未就绪或发生提前请求")
    snap(view, server, "01-templates")
    require(view.click(label), "模板按钮未响应")
    view.wait(EDITOR + ".innerText.trim().length>8")
    view.wait("[...document.querySelectorAll('button[aria-pressed=true]')].some(b=>b.getAttribute('aria-label')===" +
              json.dumps(label) + ")")
    snap(view, server, "02-template")
    return label


def add_reference(view, server):
    guard(view, server)
    encoded = base64.b64encode(ORIGINAL).decode()
    script = """(()=>{
      const target=document.querySelector('.composer-tiptap');
      const rect=target.getBoundingClientRect(), dt=new DataTransfer();
      dt.items.add(new File([Uint8Array.from(atob('$PNG'),c=>c.charCodeAt(0))],'参考图.png',{type:'image/png'}));
      for(const type of ['dragenter','dragover','drop']){
        const event=new DragEvent(type,{bubbles:true,cancelable:true,dataTransfer:dt,
          clientX:rect.x+rect.width/2,clientY:rect.y+rect.height/2});
        if(event.dataTransfer?.files.length!==1)Object.defineProperty(event,'dataTransfer',{value:dt});
        target.dispatchEvent(event);
      }
      return dt.files[0].size;
    })()"""
    require(view.js(script.replace("\n", " ").replace("$PNG", encoded)) == len(ORIGINAL), "参考图投递失败")
    view.wait("[...document.images].some(i=>i.src.startsWith('blob:')&&i.complete&&i.naturalWidth===128)")


def submit(view, server, prompt, number):
    require(view.text(prompt), "无法修改提示词")
    view.wait(EDITOR + ".innerText.trim()===" + json.dumps(prompt))
    view.wait(SEND + "?.getAttribute('aria-disabled')==='false'")
    require(len(server.calls) == number - 1, "未点击前意外提交")
    snap(view, server, "03-prompt" if number == 1 else "06-edit")
    require(view.click("发送"), "无法发送绘图请求")
    view.wait(f"document.querySelectorAll({json.dumps(THUMB)}).length==={number}", timeout=14)
    guard(view, server)
    require(len(server.calls) == number, "供应商请求次数错误")
    rows, files = saved(view)
    require(len(rows) == number and rows[0]["prompt"] == prompt and not rows[0].get("deletedAt"), "绘图历史未保存")
    require(rows[0]["modelId"] == PROVIDER + "::" + MODEL, "模型标识未保存")
    output, = rows[0]["files"]["output"]
    require(files[output] == (ORIGINAL if number == 1 else EDITED), "文件库内容与响应不同")
    if number == 2:
        source, = rows[0]["files"]["input"]
        require(files[source] == ORIGINAL, "参考图未保存")
    return output


def select_image(view, server, file_id, data, name, *, preview=False):
    width, height = struct.unpack(">II", data[16:24])
    src = "rsfile://localhost/" + file_id + "/item"
    thumb = f"document.querySelector('{THUMB}[src=\"{src}\"]')"
    view.wait(thumb + f"?.naturalWidth==={width}")
    require(view.press(thumb + ".closest('button')"), "绘图历史选择失败")
    view.wait(f"document.querySelector('{ART}')?.src==={json.dumps(src)}")
    loaded = (f"i?.src==={json.dumps(src)} && i.complete && i.naturalWidth==={width} && "
              f"i.naturalHeight==={height} && i.getBoundingClientRect().width>0 && getComputedStyle(i).opacity==='1'")
    view.wait(f"(()=>{{const i=document.querySelector('{ART}');return {loaded}}})()")
    snap(view, server, name + "-artboard")
    if not preview:
        return
    require(view.press(f"document.querySelector('{ART}')"), "无法打开原图预览")
    view.wait(f"[...document.querySelectorAll('[role=dialog] img')].some(i=>{loaded})")
    snap(view, server, name + "-preview")


def run():
    profile = None
    stamp = RUNNER.stat().st_mtime_ns
    def setup(folder):
        nonlocal profile
        profile = folder
        seed(folder, server)

    with local_provider() as server:
        try:
            with WebView(PURPOSE, setup=setup, port=server.server_port) as view:
                first_pid = view.proc.pid
                workspace(view, server)
                template = choose_template(view, server)
                first = submit(view, server, PROMPT, 1)
                # The hidden WebView can pause presentation animations; revisit the saved history.
                new_draft(view)
                select_image(view, server, first, ORIGINAL, "04-original")
                new_draft(view)
                add_reference(view, server)
                snap(view, server, "05-reference")
                second = submit(view, server, EDIT, 2)
                new_draft(view)
                select_image(view, server, second, EDITED, "07-edited", preview=True)
                before = saved(view)
                require(first != second and len(server.calls) == 2, "生成和编辑记录未独立")
            require(RUNNER.stat().st_mtime_ns == stamp, "测试版本已更改")
            with WebView(PURPOSE, profile=profile, port=server.server_port) as view:
                require(view.proc.pid != first_pid, "没有重启测试进程")
                workspace(view, server)
                require(before == saved(view), "刚重开时绘图记录或文件字节变化")
                select_image(view, server, second, EDITED, "08-reopened-edited")
                select_image(view, server, first, ORIGINAL, "09-reopened-original", preview=True)
                rows, files = saved(view)
                require(files == before[1] and len(rows) == len(before[0]), "浏览历史后图片或记录数量变化")
                # usePaintingList.select saves the outgoing prompt before selecting another row.
                changes = [[key for key in row.keys() | old.keys() if row.get(key) != old.get(key)]
                           for row, old in zip(rows, before[0])]
                require(all(set(keys) <= {"updatedAt"} for keys in changes), f"浏览历史后记录变化：{changes}")
                require(len(server.calls) == 2 and not server.errors, "重开后意外发起请求")
                info = dict(runnerMtimeNs=stamp, hidden=True, viewport=[1160,780], port=server.server_port,
                            pids=[first_pid, view.proc.pid], template=template, calls=server.calls,
                            rows=before[0], bytesById={k:len(v) for k,v in before[1].items()}, reopened=True,
                            changedWhenSelectingHistory=changes)
            result = CONTEXT / "rs-notes/renderer" / ("painting-" + profile.name.rsplit("-",1)[1][:10])
            result.mkdir(parents=True)
            for file in profile.glob("*.png"):
                shutil.copyfile(file, result/file.name)
            (result/"result.json").write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n")
            print(result)
        finally:
            if profile and profile.parent == CONTEXT and profile.name.startswith("renderer-probe-painting-") and profile.exists():
                shutil.rmtree(profile)


if __name__ == "__main__":
    run()
