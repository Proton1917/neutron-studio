"""聊天与文件库的附件验收。

在已获授权的后台验收时段，启动签名应用驱动。
python3 -B rs/tests/macos/renderer/live.py --run --suite attachments --hold --reopen
  attachments edit regenerate   从「附件顺序」打开用户消息编辑器，核对三份附件，取消并重新生成
  reopen                         重开后读回原问题、新旧两个回答，再次打开用户消息编辑器
  quit

上述操作使用已保存的公开附件。重新编辑取自消息记录，未验证未提交草稿自动恢复、Finder 拖放或文件选择器。
在另一份新资料上独立验收手动拖放。
  attachments prepare       在空白话题输入公开题面，保持未发送
  保持光标在题面末尾，将 .context/rs-notes/composer-input 的 01.txt、02.png、03.pdf 按顺序拖到输入框。
  attachments draft fail send
  attachments library       打开文件页，看到提示后手动向文件列表拖入同一组三份原件
  attachments return        复核文件列表与聊天，再次读取两类独立记录
  reopen                    统一入口只重开一次，核对原消息 ID、文件 ID 与保存的字节
  quit

脚本不访问剪贴板、文件面板或其他应用。窗口不可投递或投递会激活应用时，
停止手动操作并保留已有证据。以下隐藏窗口测试单独记录。

隐藏 WKWebView 辅助探针，仅供 rs/src-tauri/examples/window_probe.rs 内的公开样本使用。
先在聊天输入框输入“核对附件顺序和内容”，或进入独立文件页。
将 --probe draft 或 --probe library 输出的单行 JS 传给 window_probe 的标准输入，
以 DataTransfer 发送三份公开文件。界面更新后用 --probe status 核对实际显示结果。
--check 只核对控件树、文件与模型配置，不启动应用或连接服务。
"""

import argparse
from contextlib import closing
from copy import deepcopy
import json
from pathlib import Path
import re
import sqlite3
import sys
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TESTS = HERE.parents[1]
sys.path[:0] = [str(TESTS / sub) for sub in ("macos/matrix", "macos/renderer", "compare/fixtures", "compare")]

import evidence
import flows
from live import PORT, body, require
from sample import CONTEXT, FILES, HELPER, INPUT, PROMPT, TOPICS, files, originals, topics
from scenarios import Session
from seed import isolated
from wire import Reply

HISTORY = ("edit", "regenerate")
CASES = (*HISTORY, "prepare", "draft", "fail", "send", "library", "return")
QUESTION = "核对附件顺序和内容"
# insertComposerTokenAtCursor inserts one separator after each attachment chip.
COMPOSED = QUESTION + " " * len(FILES)
FINAL = "【本地合成】已按顺序核对正文、文本文件、PNG 与 PDF。"
ASSISTANT, NEW, FIELD, SEND = "AXButton=编辑助手: 数学家", "AXButton=新对话", "AXTextArea", "AXButton=发送"
HOME, LIBRARY = "AXButton=对话", "AXButton=文件"
MODEL, LIMITED = "RS 附件原件", "RS 附件无视觉"
RECEIPT = "attachment-state.json"


def local_models(server):
    require(server.server_port == PORT == 18936, "附件专项仅使用 18936 本机回放")
    return [dict(id="rs-files::" + slug, name=name, protocol="chat", endpoint=f"http://127.0.0.1:{PORT}/v1",
                 model=slug, temperature=None, maxTokens=None, contextWindow=128000, effort=None, provider=None,
                 tools=False, vision=vision, pdf=True, retries=0, maxToolRounds=8)
            for name, slug, vision in [(MODEL, "rs-attachments", True), (LIMITED, "rs-attachments-text", False)]]


def public_files():
    expected = list(originals())
    require(INPUT.resolve() == INPUT, "公开样本目录不可经符号链接")
    if not INPUT.exists():
        INPUT.mkdir(parents=True)
        for name, _, raw in expected:
            with (INPUT / name).open("xb") as output:
                output.write(raw)
    for name, _, raw in expected:
        path = INPUT / name
        require(path.resolve() == path and path.is_file() and path.stat().st_nlink == 1
                and path.stat().st_size == len(raw) and path.read_bytes() == raw, f"公开附件 {name} 与基准不符")
    return expected


def configure(folder):
    """仅给附件专用新样本加原版的「文件」侧栏收藏。禁止替换现有偏好或写入业务数据。"""
    path = isolated(folder) / "neutron.sqlite3"
    require(path.resolve() == path and path.is_file() and path.stat().st_nlink == 1, "需要新的附件测试资料")
    apps = [dict(type="shortcut", id="sidebar-shortcut:core.app:" + key,
                 target=dict(kind="resource", locator=dict(providerId="core.app", resourceId=key)))
            for key in ("assistants", "translate", "paintings", "knowledge", "files")]
    with closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        require(not db.execute("SELECT 1 FROM file_item LIMIT 1").fetchone()
                and not db.execute("SELECT 1 FROM records WHERE scope='preferences' AND key='ui.sidebar_shortcut'").fetchone()
                and set(db.execute("SELECT id,name,prompt FROM assistant")) ==
                {("default", "默认助手", ""), (HELPER, "数学家", PROMPT)}, "不是全新的公开附件样本")
        db.execute("INSERT INTO records VALUES ('preferences','ui.sidebar_shortcut',?)", (json.dumps(apps),))


def probe(action):
    require(action in {"draft", "library", "status"}, "未知的附件检查项")
    raw_files = public_files()
    # The input pipe accepts one expression per line and does not await JavaScript promises.
    script = r"""
    (() => {
      if (location.protocol !== 'tauri:' || location.hostname !== 'localhost')
        throw Error('仅允许已指定的本机 Tauri 探针');
      const visible = (selector) => Array.from(document.querySelectorAll(selector))
        .filter(e => e.getClientRects().length && !e.closest('[inert],[aria-hidden=true]'));
      const composer = visible('[data-ui~="chat.composer"]');
      const library = visible('[data-ui~="files.content"]');
      const names = ['01.txt','02.png','03.pdf'];
      const picked = visible('[data-ui~="chat.composer"] [data-composer-token-kind=file]');
      const rows = visible('[data-ui~="files.row"]');
      const labels = els => els.map(e => names.find(n =>
        [e.textContent, e.getAttribute('title'), e.getAttribute('aria-label')].some(s=>s?.includes(n))) || '?');
      const action = '$ACTION';
      if (action === 'status') {
        const send = visible('[data-ui~="chat.composer.action.send"]')[0];
        const text = document.body.innerText;
        return {composer:composer.length,library:library.length,draft:labels(picked),rows:labels(rows),
          enabled:!!send && !send.disabled && send.getAttribute('aria-disabled')!=='true',
          question:composer.some(el => el.textContent.includes('核对附件顺序和内容')),
          blocked:text.includes('不支持图片'),answered:text.includes('已按顺序核对正文'),
          images:visible('img[src^="rsfile:"]').map(el => [el.complete,el.naturalWidth,el.naturalHeight])};
      }
      const nodes = action === 'draft' ? composer : library;
      if (nodes.length !== 1 || (action==='draft' && picked.length))
        throw Error('未定位唯一目标或草稿已有附件');
      const target=nodes[0], bounds=target.getBoundingClientRect();
      const dt = new DataTransfer();
      for (const f of $FIXTURES) {
        const data=Uint8Array.from(atob(f.base64), c=>c.charCodeAt(0));
        dt.items.add(new File([data],f.name,{type:f.mime}));
      }
      const items = Array.from(dt.files,f=>[f.name,f.type,f.size]);
      if (items.length!==3 || !items.every((item,i)=>item[0]===names[i]))
        throw Error('WebKit 未保留三份公开附件');
      const received = ['dragenter','dragover','drop'].map(type=>{
        const event=new DragEvent(type,{bubbles:true,cancelable:true,dataTransfer:dt,
          clientX:bounds.x+bounds.width/2,clientY:bounds.y+bounds.height/2});
        if (event.dataTransfer?.files?.length!==3)
          Object.defineProperty(event,'dataTransfer',{value:dt});
        target.dispatchEvent(event);
        return event.defaultPrevented;
      });
      return {action,items,received,synthetic:true};
    })()
    """
    from base64 import b64encode
    data = [] if action == "status" else [dict(name=n, mime=m, base64=b64encode(b).decode())
                                          for n, m, b in raw_files]
    return " ".join(script.replace("$ACTION", action).replace("$FIXTURES", json.dumps(data)).splitlines()).strip()


class Upload(Session):
    def __init__(self, allowed, *, from_history=False):
        super().__init__("attachments")
        self.allowed = allowed
        self.prompt = QUESTION if from_history else COMPOSED

    def choose(self, event, request, turns, names, serial):
        text, image, document = files()
        parts = turns[-1]["content"]
        expected = [
            dict(type="text", text=self.prompt),
            dict(type="text", text=text["name"] + "\n" + text["data"]),
            dict(type="image_url", image_url=dict(url="data:image/png;base64," + image["data"])),
            dict(type="file", file=dict(filename=document["name"], file_data="data:application/pdf;base64," + document["data"])),
        ]
        event["checks"].update(
            authorized=self.allowed, route=event["protocol"] == "chat" and request["model"] == "rs-attachments",
            once=event["n"] == 1, fresh=sum(t.get("role") == "user" for t in turns) == 1,
            order=turns[-1].get("role") == "user" and parts == expected,
        )
        for key, part in zip(("prompt", "text", "png", "pdf"), expected):
            event["checks"][key] = isinstance(parts, list) and part in parts
        return Reply("answer", FINAL)


def guard(ui):
    ui.preflight()
    require(ui.shared and ui.db == isolated(ui.profile) / "neutron.sqlite3" and ui.db.resolve() == ui.db
            and ui.db.stat().st_nlink == 1 and ui.out.resolve() == ui.out
            and ui.out.is_relative_to(evidence.directory(ui.build)), "附件专项仅使用本轮独立资料和证据目录")
    require(all(model in ui.models for model in local_models(ui.server)), "缺少本机专用的两个附件回放模型")
    public_files()


def read_state(ui, previous=None):
    directory = previous or ui.out.parent
    path = directory / RECEIPT
    require(path.resolve() == path and directory.is_relative_to(evidence.directory(ui.build)), "附件记录目录无效")
    if not path.exists() and previous is None:
        return dict(pid=int(ui.pid), build=ui.build, profile=ui.profile.name, steps=[])
    require(path.is_file() and path.stat().st_nlink == 1, "需要同一轮的附件记录")
    state = json.loads(path.read_text())
    require(state["build"] == ui.build and state["profile"] == ui.profile.name
            and (state["pid"] != int(ui.pid)) == (previous is not None), "进程、资料或构建与前一阶段不符")
    return state


def save_state(ui, state):
    # Never put results in the application database or overwrite an earlier step's evidence.
    data = json.dumps(state, ensure_ascii=False, indent=2) + "\n"
    target = ui.out.parent / RECEIPT
    pending = ui.out / "attachment-pending.json"
    with pending.open("x") as out:
        out.write(data)
    pending.replace(target)


def capture(ui, label, **details):
    path = ui.out / ("attachments-" + label)
    require(path.resolve() == path and not path.with_suffix(".png").exists(), "证据路径无效或已被使用")
    info = ui.capture_window(path.with_suffix(".png"))
    info.update(entry=evidence.ENTRY, pid=int(ui.pid), executableMtimeNs=ui.build,
                synthetic=True, stage=label, **details)
    with path.with_suffix(".json").open("x") as out:
        json.dump(info, out, ensure_ascii=False, indent=2)


def children(tree, target):
    lines = tree.splitlines()
    positions = [i for i, line in enumerate(lines) if line.lstrip().startswith(target + " ")]
    require(len(positions) == 1, "需要唯一的控件 " + target)
    start, = positions
    depth = len(lines[start]) - len(lines[start].lstrip())
    content = []
    for line in lines[start+1:]:
        if len(line) - len(line.lstrip()) <= depth:
            break
        content.append(line)
    return content


def draft_controls(tree):
    names = []
    for line in children(tree, FIELD):
        for name in re.findall(r"(?<![a-zA-Z0-9_.-])0[123]\.(?:txt|png|pdf)(?![a-zA-Z0-9_.-])", line):
            if not names or names[-1] != name:
                names.append(name)
    return names


def sent_controls(tree):
    # The message cards can expose the stem and suffix separately. Exclude sidebar and composer labels.
    content = children(tree, 'AXGroup "消息"')
    cards = [re.match(r'\s*AXButton "(01(?:\.txt)?|03(?:\.pdf)?)"', line) for line in content]
    names = {match[1].split(".")[0] for match in cards if match}
    return names == {"01", "03"} and any(line.lstrip().startswith("AXImage ") for line in content)


def fresh(ui, state):
    with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
        row = db.execute("""SELECT t.assistant_id,t.active_leaf_id,count(m.id)
                FROM selection s JOIN topic t ON s.topic_id=t.id LEFT JOIN message m ON m.topic_id=t.id
                WHERE t.id=? AND t.archived=0 GROUP BY t.id""", (state["topic"],)).fetchone()
    require(row == (HELPER, None, 0), "需保留本轮数学家空白话题，已有消息时不重发")


def draft(ui, state):
    ui.wait(ASSISTANT, SEND, FIELD, condition=lambda: draft_controls(ui.tree) == list(FILES)
            and "[不可用]" not in next(ui.lines(SEND)), timeout=5)
    fresh(ui, state)


def choose(ui, model):
    if ui.state()["modelId"] == model["id"]:
        return
    ui.wait(flows.PICKER)
    ui.press(flows.PICKER)
    multiple = "AXCheckBox=多选"
    ui.wait(flows.MODEL, multiple)
    if '"1"' in next(ui.lines(multiple)):
        ui.press(multiple)
        ui.wait(multiple, condition=lambda: '"0"' in next(ui.lines(multiple)))
    flows.choose_model(ui, model["name"])
    ui.wait(flows.PICKER, absent=(flows.MODEL,), condition=lambda: ui.state()["modelId"] == model["id"])


def sample_pair():
    return next(rows for key, *_, rows in topics() if key == "attachments")


def verify_history(saved, state, model):
    leaf, messages = saved
    original, prior = sample_pair()
    require(messages.get(original["id"]) == original and body(original) == QUESTION
            and original["attachments"] == list(files()), "公开问题或三份原件改变")
    if not state.get("answer"):
        require(len(messages) == 2 and leaf == prior, "只可对尚未重新生成的公开问题执行一次")
        return
    previous = messages[prior["id"]]
    # Combining replies assigns a group and advances the existing reply's revision.
    require(len(messages) == 3 and previous == dict(prior, groupId=leaf["groupId"], revision=previous["revision"])
            and previous["revision"] >= prior["revision"] and leaf["groupId"]
            and leaf["id"] == state["answer"] and leaf["id"] != prior["id"]
            and leaf["topicId"] == original["topicId"] and leaf["parentId"] == original["id"]
            and leaf["role"] == "assistant" and leaf["status"] == "complete" and body(leaf) == FINAL
            and leaf["system"] == PROMPT and not leaf["attachments"]
            and all(leaf["model"][k] == model[k] for k in ("id", "protocol", "model", "endpoint")),
            "原回答、新回答、分组、模型或回环端点不符")


def open_history(ui, state):
    topic = evidence.IDS["attachments"]
    if ui.state()["topic"] != topic:
        if ui.has("AXCheckBox=显示侧边栏"):
            ui.press("AXCheckBox=显示侧边栏")
        ui.wait("AXCheckBox=话题")
        if '"0"' in next(ui.lines("AXCheckBox=话题")):
            ui.press("AXCheckBox=话题")
        field = "AXTextField=搜索对话..."
        title = TOPICS["attachments"]
        row = "AXStaticText=" + title + " 归档"
        ui.wait(field)
        filtered = not ui.has(row)
        try:
            if filtered:
                ui.action("set", field, value=title)
            ui.wait(row, timeout=10)
            require(len(list(ui.lines(row))) == 1, "附件顺序话题不唯一")
            ui.press(row)
            ui.wait(ASSISTANT, FIELD, condition=lambda: ui.state()["topic"] == topic, timeout=12)
        finally:
            if filtered:
                ui.action("set", field, value="")
    ui.wait(ASSISTANT, flows.PICKER, FIELD, SEND, "AXGroup=消息", "=~" + QUESTION, "AXButton=编辑",
            "AXButton=重新生成", condition=lambda: ui.state()["topic"] == topic, timeout=12)
    original, prior = sample_pair()
    verify_history(ui.saved(), state, local_models(ui.server)[0])
    require("[不可用]" in next(ui.lines(SEND)) and not draft_controls(ui.tree), "已有草稿，不能进入公开问题编辑")
    state.update(source="saved-message", topic=topic, question=original["id"], priorAnswer=prior["id"])


def edit_history(ui, state, *, reopened=False):
    saved = ui.saved()
    stage = "edit-reopen" if reopened else "edit"
    with ui.server.lock:
        wire = deepcopy(ui.server.session.status())
    ui.press("AXButton=编辑", 1)
    ui.wait("AXButton=取消编辑")
    try:
        ui.wait(FIELD, "AXButton=保存", condition=lambda: draft_controls(ui.tree) == list(FILES)
                and QUESTION in "\n".join(children(ui.tree, FIELD)), timeout=6)
        capture(ui, stage, question=state["question"], source=state["source"],
                names=draft_controls(ui.tree), action="用户消息编辑，未保存")
    finally:
        (ui.out / f"attachments-{stage}.ax").write_text(ui.tree)
        ui.press("AXButton=取消编辑")
        ui.wait(FIELD, SEND, absent=("AXButton=取消编辑",),
                condition=lambda: "[不可用]" in next(ui.lines(SEND)) and not draft_controls(ui.tree))
    require(ui.saved() == saved, "取消编辑改变了原消息")
    with ui.server.lock:
        require(ui.server.session.status() == wire, "编辑或取消操作不应发出请求")


def regenerate_history(ui, state):
    model = local_models(ui.server)[0]
    choose(ui, model)
    guard(ui)
    require(ui.state()["topic"] == evidence.IDS["attachments"] and ui.state()["modelId"] == model["id"],
            "公开话题或模型选择改变")
    verify_history(ui.saved(), state, model)
    ui.wait("AXButton=重新生成", "=~" + QUESTION)
    session = Upload(True, from_history=True)
    with ui.server.lock:
        ui.server.session = session
        ui.server.whole = False
    ui.click("重新生成", 1)
    ui.wait("=~已按顺序核对正文", SEND, condition=lambda: ui.selected_status("complete"), timeout=20)
    with ui.server.lock:
        wire = deepcopy(session.status())
        require(ui.server.session is session and wire["requests"] == 1 and not wire["failures"]
                and wire["events"][0]["sent"] and wire["events"][0]["checks"]["order"],
                "未观察到唯一且附件字节和顺序正确的重新生成请求")
    saved = ui.saved()
    state.update(answer=saved[0]["id"], wire=wire)
    verify_history(saved, state, model)
    capture(ui, "regenerate", source=state["source"], question=state["question"], names=list(FILES),
            priorAnswer=state["priorAnswer"], answer=state["answer"], wire=wire)


def prepare(ui, state):
    require(not state.get("topic"), "本轮已准备，请继续核对原草稿")
    ui.wait(ASSISTANT, NEW, FIELD, SEND)
    require("[不可用]" in next(ui.lines(SEND)) and not draft_controls(ui.tree), "现有草稿不能被覆盖")
    before = ui.state()
    if before["leaf"]:
        ui.press(NEW)
        ui.wait(SEND, FIELD, ASSISTANT, absent=("AXButton=编辑",),
                condition=lambda: ui.state()["topic"] != before["topic"] and not ui.state()["leaf"])
    state["topic"] = ui.state()["topic"]
    fresh(ui, state)
    choose(ui, local_models(ui.server)[0])
    ui.wait(FIELD, SEND, condition=lambda: "[不可用]" in next(ui.lines(SEND)))
    require(not draft_controls(ui.tree), "新话题已有草稿")
    flows.enter_text(ui, FIELD, QUESTION)
    ui.wait(SEND, condition=lambda: "[不可用]" not in next(ui.lines(SEND)))
    capture(ui, "prepare", topic=state["topic"], prompt=QUESTION)
    print("手动步骤：保持应用在后台，向原版输入框按顺序拖入", INPUT, "内的", *FILES,
          "。如投递会激活应用，请停在此处。文件显示后输入 attachments draft fail send", flush=True)


def submit(ui, state, allowed):
    fresh(ui, state)
    model = local_models(ui.server)[0 if allowed else 1]
    choose(ui, model)
    draft(ui, state)
    guard(ui)
    session = Upload(allowed)
    with ui.server.lock:
        ui.server.session = session
        ui.server.whole = False
    ui.click("发送")
    if not allowed:
        ui.wait("=~不支持图片", "=~02.png", FIELD, SEND)
        capture(ui, "fail", topic=state["topic"], rejected="02.png", reason="不支持图片")
        draft(ui, state)
        with ui.server.lock:
            require(ui.server.session is session and not session.events, "模型不接收图片时仍发出了请求")
        return
    ui.wait("=~已按顺序核对正文", SEND, condition=lambda: ui.selected_status("complete"), timeout=20)
    with ui.server.lock:
        wire = deepcopy(session.status())
        require(ui.server.session is session and not wire["failures"] and wire["requests"] == 1
                and wire["events"][0]["sent"] and wire["events"][0]["checks"].get("order"),
                "未观察到唯一且字节和顺序正确的附件请求")
    verify_chat(ui, state, model)
    state["wire"] = wire
    capture(ui, "sent", topic=state["topic"], answer=state["answer"], wire=wire)


def verify_chat(ui, state, model):
    if ui.state()["topic"] != state["topic"]:
        with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
            title, = db.execute("SELECT title FROM topic WHERE id=? AND assistant_id=?",
                                (state["topic"], HELPER)).fetchone()
        require(title in (QUESTION, "新话题", "新对话"), "未能确认已保存的公开话题名称")
        if ui.has("AXCheckBox=显示侧边栏"):
            ui.press("AXCheckBox=显示侧边栏")
        ui.wait("AXCheckBox=话题")
        if '"0"' in next(ui.lines("AXCheckBox=话题")):
            ui.press("AXCheckBox=话题")
        row = "AXStaticText=" + title + " 归档"
        ui.wait(row)
        require(len(list(ui.lines(row))) == 1, "存在同名话题，请手动选中先前的公开问答")
        ui.press(row)
    ui.wait(ASSISTANT, FIELD, SEND, "=~已按顺序核对正文",
            condition=lambda: ui.state()["topic"] == state["topic"] and "[不可用]" in next(ui.lines(SEND)), timeout=12)
    answer, messages = ui.saved()
    question = messages[answer["parentId"]]
    require(len(messages) == 2 and answer["topicId"] == state["topic"] == question["topicId"]
            and question["role"] == "user" and not question["parentId"] and body(question) == COMPOSED
            and answer["role"] == "assistant" and answer["status"] == "complete" and body(answer) == FINAL
            and answer["system"] == PROMPT and not answer["attachments"]
            and all(answer["model"][key] == model[key] for key in ("id", "protocol", "endpoint", "model"))
            and question["attachments"] == list(files()), "SQLite 问答、原件、名称、MIME 或附件顺序与实际请求不一致")
    for key, row in [("question", question), ("answer", answer)]:
        require(state.setdefault(key, row["id"]) == row["id"], "重开后问题或回答 ID 改变")
    require(not draft_controls(ui.tree), "发送成功后仍有未清除的附件")
    ui.wait("AXGroup=消息", condition=lambda: sent_controls(ui.tree), timeout=6)


def library_ids(ui):
    with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
        return {row[0] for row in db.execute("SELECT id FROM file_item")}


def verify_items(ui, ids):
    with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
        rows = db.execute("SELECT id,meta,content FROM file_item WHERE id IN (?,?,?)", tuple(ids)).fetchall()
    expected = {name: (mime, raw) for name, mime, raw in public_files()}
    found = {}
    for identifier, meta, content in rows:
        value = json.loads(meta)
        name = value["name"]
        require(name in expected and name not in found and value["id"] == identifier
                and not value.get("deletedAt") and value["size"] == len(content)
                and expected[name] == (value["mime"], content), "文件库原件、大小或类型不符")
        found[name] = identifier
    require(found.keys() == expected.keys(), "文件库未完整导入三份公开原件")
    return found


def library(ui, state, importing=False):
    before = library_ids(ui)
    ui.wait(LIBRARY, HOME)
    ui.press(LIBRARY)
    try:
        ui.wait(HOME, "=~所有文件", "=~上传文件", timeout=10)
        if importing:
            print("手动步骤：向文件列表一次拖入", INPUT, "内三份原件。保持后台，最长等待 90 秒。", flush=True)
            until = time.monotonic() + 90
            while len(library_ids(ui) - before) < 3 and time.monotonic() < until:
                time.sleep(.35)
            guard(ui)
            added = library_ids(ui) - before
            require(len(added) == 3, "未观察到三份新增的独立文件，已有消息附件不能代替文件库导入")
            state["files"] = verify_items(ui, added)
        else:
            require(verify_items(ui, state["files"].values()) == state["files"], "文件 ID 或关联内容改变")
        ui.wait(*["=~" + name for name in FILES], timeout=10)
        capture(ui, "library" if importing else "library-read", ids=state["files"])
    finally:
        if ui.has(HOME) and not ui.has(FIELD):
            ui.press(HOME)
    ui.idle()


def run(ui, cases=None):
    require(cases and set(cases) <= set(CASES), "请指定 attachments edit regenerate 或单独执行 attachments prepare")
    guard(ui)
    state = read_state(ui)
    steps = set(state["steps"]) | set(cases)
    require(not (steps & set(HISTORY)) or steps <= set(HISTORY), "已保存消息和手动拖放需分开验收")
    for step in cases:
        require(step not in state["steps"], "本轮已经记录该操作，不能重复导入或提交")
        if step in HISTORY:
            open_history(ui, state)
            if step == "edit":
                edit_history(ui, state)
            else:
                regenerate_history(ui, state)
        elif step == "prepare":
            prepare(ui, state)
        elif step == "draft":
            require("prepare" in state["steps"], "请先执行 attachments prepare")
            draft(ui, state)
            capture(ui, "draft", topic=state["topic"], names=draft_controls(ui.tree))
        elif step in ("send", "fail"):
            require("draft" in state["steps"] and "send" not in state["steps"], "需先核对未提交的三份附件")
            submit(ui, state, allowed=step == "send")
        elif step == "library":
            library(ui, state, importing=True)
        else:
            require("files" in state and "answer" in state, "尚未完成真实发送及独立导入")
            library(ui, state)
            verify_chat(ui, state, local_models(ui.server)[0])
            capture(ui, "return", topic=state["topic"], answer=state["answer"])
        state["steps"].append(step)
        save_state(ui, state)
    with (ui.out / RECEIPT).open("x") as handle:
        json.dump(state, handle, ensure_ascii=False, indent=2)


def verify_reopen(ui, before):
    guard(ui)
    state = read_state(ui, before)
    if state.get("source") == "saved-message":
        open_history(ui, state)
        if "answer" in state:
            ui.wait("=~已按顺序核对正文", condition=lambda: ui.selected_status("complete"))
        capture(ui, "reopen", source=state["source"], originalPid=state["pid"], question=state["question"],
                priorAnswer=state["priorAnswer"], answer=state.get("answer"), names=list(FILES))
        if "edit" in state["steps"]:
            edit_history(ui, state, reopened=True)
        return
    require("files" in state or "answer" in state, "重开前只有未提交的草稿，未取得保存证据")
    if "files" in state:
        library(ui, state)
    if "answer" in state:
        verify_chat(ui, state, local_models(ui.server)[0])
    capture(ui, "reopen", originalPid=state["pid"], question=state.get("question"),
            answer=state.get("answer"), files=state.get("files"))


def check():
    from types import SimpleNamespace
    public_files()
    sample = evidence.AX_FIXTURES
    tree = (sample / "combined.ax").read_text()
    require(not draft_controls(tree), "空输入框误命中附件")
    require(not sent_controls(tree), "普通数学对话中的图标被误识别为附件")
    for target in (ASSISTANT, NEW, SEND, HOME, flows.PICKER, "AXButton=输入快捷面板",
                   "AXButton=编辑", "AXButton=重新生成", "AXTextField=搜索对话...",
                   "AXStaticText=" + TOPICS["attachments"] + " 归档"):
        role, name = target.split("=", 1)
        require(any(line.lstrip().startswith(role + " ") and f'"{name}"' in line for line in tree.splitlines()),
                "原始 AX 记录缺少入口 " + name)
    picker = (sample / "model.ax").read_text()
    require('AXCheckBox "多选"' in picker, "模型选择器缺少多选开关")
    flows.model_target(picker, "DeepSeek Flash 1214 · OpenRouter")
    models = local_models(SimpleNamespace(server_port=PORT))
    original, prior = sample_pair()
    verify_history((prior, {m["id"]: m for m in (original, prior)}), {}, models[0])
    require(Upload(True).prompt == COMPOSED and Upload(True, from_history=True).prompt == body(original),
            "拖入草稿和已保存消息使用了错误的题面")
    require(len(models) == 2 and models[0]["vision"] and not models[1]["vision"] and all(m["pdf"] for m in models),
            "未保留附件原件和无视觉两组配置")
    print("已对照真实控件树和公开附件。未操作应用、剪贴板、文件面板或网络。")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    cmd = parser.add_mutually_exclusive_group(required=True)
    cmd.add_argument("--probe", choices=("draft", "library", "status"))
    cmd.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if args.check:
        check()
    else:
        print(probe(args.probe))
