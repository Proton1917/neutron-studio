"""原版聊天入口的助手、编辑、检索和归档验收。

python3 -B rs/tests/macos/renderer/library_flows.py --check
python3 -B rs/tests/macos/renderer/live.py --run --suite library --reopen
共用签名实例和本机回放服务。SQLite 只用于检查界面操作已提交的结果。
"""

import json
import re
import sqlite3
import sys
import time
from contextlib import closing
from copy import deepcopy
from pathlib import Path
from uuid import UUID

HERE = Path(__file__).resolve().parent
if __name__ == "__main__":
    sys.dont_write_bytecode = True
    sys.path[:0] = [
        str(HERE.parent / "matrix"),
        str(HERE),
        str(HERE.parents[1] / "compare"),
        str(HERE.parents[1] / "compare/fixtures"),
    ]

import evidence
import flows
from driver import Missing
from live import PORT, body, require
from sample import FLASH, HELPER, PROMPT
from scenarios import Session
from wire import Reply

CASES = ("assistant", "new-topic", "edit-history", "search-jump", "archive-restore", "delete-answer", "parallel-edit")
NAME, INSTRUCTION = "组合数学验收", "仅讨论公开组合数学样本。"
MATH, SEND, NEW = "AXButton=编辑助手: 数学家", "AXButton=发送", "AXButton=新对话"
TITLE = "AXStaticText=矩形覆盖 归档"
TOPIC_SEARCH = "AXTextField=搜索对话..."
PREV, NEXT = "AXButton=上一页", "AXButton=下一页"
MULTI = "AXCheckBox=多选"
PAIR = ("library-left", "library-right")


def local_models(server):
    require(server.server_port == PORT, "资料验收只使用本机联合回放服务")
    return [
        dict(
            id="rs-library::" + name,
            name=name,
            model=name,
            protocol="chat",
            endpoint=f"http://127.0.0.1:{PORT}/v1",
            tools=False,
            maxTokens=512,
            maxToolRounds=1,
            retries=0,
        )
        for name in PAIR
    ]


def guard(ui):
    ui.preflight()
    require(
        ui.shared
        and ui.db == ui.profile / "neutron.sqlite3"
        and ui.db.resolve() == ui.db
        and ui.db.stat().st_nlink == 1
        and ui.out.resolve() == ui.out
        and ui.out.is_relative_to(evidence.RESULTS),
        "仅可使用当前实例的隔离资料及证据目录",
    )
    require(
        ui.server.server_port == PORT
        and ui.models[0]["model"] == FLASH["model"]
        and all(m["endpoint"] == f"http://127.0.0.1:{PORT}/v1" for m in ui.models),
        "模型必须全部指向本机回放服务",
    )


def rows(ui, sql, *args):
    with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute(sql, args).fetchall()


def topic_snapshot(ui, topic):
    with closing(sqlite3.connect(ui.db.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        row = db.execute("SELECT assistant_id,title,archived,active_leaf_id FROM topic WHERE id=?", (topic,)).fetchone()
        require(row, "原对话已丢失")
        items = [
            json.loads(p)
            for (p,) in db.execute("SELECT payload FROM message WHERE topic_id=? ORDER BY rowid", (topic,))
        ]
    return dict(
        topic=topic,
        assistant=row[0],
        title=row[1],
        archived=bool(row[2]),
        leaf=row[3],
        messages=[
            dict(
                id=m["id"],
                parent=m["parentId"],
                role=m["role"],
                text=body(m),
                status=m["status"],
                group=m.get("groupId"),
                usage=m["usage"],
                model=(m.get("model") or {}).get("id"),
            )
            for m in items
        ],
    )


def write(path, data):
    with path.open("x", encoding="utf-8") as file:
        json.dump(data, file, ensure_ascii=False, indent=2)


def take(ui, name, **details):
    guard(ui)
    target = ui.out / ("library-" + name)
    require(not target.with_suffix(".png").exists(), "同名截图已存在")
    info = ui.capture_window(target.with_suffix(".png"))
    info.update(pid=int(ui.pid), executableMtimeNs=ui.build, entry=evidence.ENTRY, selection=ui.state(), **details)
    write(target.with_suffix(".json"), info)
    print("助手与话题", name, flush=True)


def show_topics(ui):
    ui.wait("AXButton=打开全局搜索")
    if ui.has("AXCheckBox=显示侧边栏"):
        ui.press("AXCheckBox=显示侧边栏")
    ui.wait("AXCheckBox=话题")
    if '"0"' in next(ui.lines("AXCheckBox=话题")):
        ui.press("AXCheckBox=话题")
    ui.wait(TOPIC_SEARCH)


def home(ui):
    from revisit import math_home
    math_home(ui)


def assistant_id(ui):
    found = rows(ui, "SELECT id,prompt FROM assistant WHERE name=?", NAME)
    if not found:
        return None
    require(len(found) == 1 and found[0][1] == INSTRUCTION, "同名助手重复或提示词不符")
    return str(UUID(found[0][0]))


def assistant_topic(ui, key):
    found = rows(ui, "SELECT id,archived,active_leaf_id FROM topic WHERE assistant_id=?", key)
    if not found:
        return None
    require(len(found) == 1 and found[0][1:] == (0, None), "新助手需要唯一的未归档空话题")
    return found[0][0]


def wait_saved(ui, action, saved, *targets, absent=()):
    # 后台窗口的退出动画可能仍占着 AX 树。先确认提交，再等主界面恢复，全程不重发操作。
    deadline = time.monotonic() + 5
    while not saved():
        if time.monotonic() >= deadline:
            ui.tree = ui.ax("tree")
            raise Missing(f"{action}尚未确认写入，未重复提交")
        time.sleep(0.12)
    try:
        ui.wait(*targets, absent=absent, timeout=15)
    except Missing as exc:
        raise Missing(f"{action}已写入，界面尚未恢复。{exc}") from exc
    require(saved(), f"{action}后已保存状态发生变化")


def assistant(ui):
    home(ui)
    ui.press("AXCheckBox=助手")
    ui.wait("=添加助手")
    key = assistant_id(ui)
    reused = key is not None
    if reused:
        ui.wait("AXCheckBox=~" + NAME)
    else:
        flows.click(ui, "添加助手")
        flows.click(ui, "新建助手")
        ui.wait("AXButton=手动创建")
        ui.press("手动创建")
        ui.wait("AXTextField=输入名称", "AXButton=下一步")
        ui.action("set", "AXTextField=输入名称", value=NAME)
        ui.wait("AXButton=下一步", condition=lambda: "[不可用]" not in next(ui.lines("AXButton=下一步")))
        ui.press("下一步")
        ui.wait("=系统提示词", "AXTextArea", "AXButton=上一步")
        require(len(list(ui.lines("AXTextArea"))) == 1, "系统提示编辑区不唯一")
        flows.enter_text(ui, "AXTextArea", INSTRUCTION)
        ui.press("下一步")
        ui.wait("AXButton=新建", "AXButton=上一步")
        ui.press("新建")
        start = "AXButton=开始对话"
        ui.wait("=~助手已创建", "AXStaticText=" + NAME, start, condition=lambda: assistant_id(ui) is not None, timeout=12)
        key = assistant_id(ui)
        require(key and assistant_topic(ui, key) is None, "开始对话前已存在助手话题")
        ui.press(start)
        wait_saved(
            ui,
            "开始对话",
            lambda: assistant_topic(ui, key) == ui.state()["topic"],
            "AXButton=编辑助手: " + NAME,
            SEND,
            "AXTextArea",
            absent=(start, "AXHeading=助手已创建"),
        )
    topic = assistant_topic(ui, key)
    require(topic and not topic_snapshot(ui, topic)["messages"], "助手的空话题缺失或已有消息")
    take(ui, "assistant", assistant=key, assistantName=NAME, topic=topic, reused=reused)
    home(ui)
    return dict(id=key, topic=topic, reused=reused)


class LibraryTurn(Session):
    """同一首轮问题的每个模型只能收到一次请求，历史分支不得混入重发。"""

    def __init__(self, step, question, responses):
        super().__init__("library-" + step)
        self.question = question
        self.responses = responses

    def choose(self, event, request, turns, names, serial):
        model = request["model"]
        checks = event["checks"]
        checks["route"] = event["protocol"] == "chat" and model in self.responses
        checks["one_call_per_model"] = not any(e.get("libraryModel") == model for e in self.events[:-1])
        checks["isolated_branch"] = [t for t in turns if t["role"] != "system"] == [
            {"role": "user", "content": self.question}
        ]
        if model in self.responses:
            event["libraryModel"] = model
        return Reply("answer", self.responses.get(model, ""))


def wire(ui):
    with ui.server.lock:
        return deepcopy(ui.server.session.status())


def arm(ui, turn):
    guard(ui)
    with ui.server.lock:
        ui.server.session = turn
        ui.server.whole = False


def empty(ui):
    home(ui)
    require("[不可用]" in next(ui.lines(SEND)), "原输入框有未发送草稿")
    ui.press(NEW)
    ui.wait(
        SEND,
        NEW,
        MATH,
        "AXTextArea",
        absent=("AXButton=编辑",),
        condition=lambda: ui.state()["topic"] != evidence.IDS["math"] and not ui.state()["leaf"],
    )
    topic = ui.state()["topic"]
    before = topic_snapshot(ui, topic)
    require(
        topic not in evidence.IDS.values()
        and before["assistant"] == HELPER
        and not before["messages"]
        and not before["archived"],
        "新话题不是数学家的独立空话题",
    )
    return topic


def completed(ui, turn, topic, expected_total):
    def ready():
        if ui.state()["topic"] != topic or not ui.selected_status("complete"):
            return False
        current = topic_snapshot(ui, topic)["messages"]
        return len(current) == expected_total and all(m["status"] == "complete" for m in current)

    ui.wait(SEND, MATH, "AXButton=编辑", absent=("AXButton=暂停", "AXButton=取消编辑"), condition=ready, timeout=18)
    result, saved = ui.saved()
    receipt = wire(ui)
    require(
        not receipt["failures"]
        and receipt["requests"] == len(turn.responses)
        and all(e["sent"] and all(e["checks"].values()) for e in receipt["events"]),
        "回环请求缺失、重复或携带了其他分支",
    )
    require(result["topicId"] == topic and body(saved[result["parentId"]]) == turn.question, "问题或选中话题不符")
    for event in receipt["events"]:
        model = event["libraryModel"]
        expected_usage = {"cost": None, **event["usage"]}
        answer = [m for m in saved.values() if m["parentId"] == result["parentId"] and body(m) == turn.responses[model]]
        require(
            len(answer) == 1
            and answer[0]["system"] == PROMPT
            and answer[0]["model"]["model"] == model
            and answer[0]["model"]["endpoint"] == ui.models[0]["endpoint"]
            and answer[0]["usage"] == expected_usage
            and answer[0]["roundUsage"] == [expected_usage],
            "问题、模型、回答和用量没有一一对应",
        )
    ui.wait("=~" + body(result), condition=lambda: ui.state()["leaf"] == result["id"])
    take(ui, turn.scenario.removeprefix("library-"), topic=topic_snapshot(ui, topic), wire=receipt)
    return result, saved


def edit(ui, turn):
    ui.wait("AXButton=编辑", SEND, "AXTextArea")
    ui.press("编辑", 1)
    ui.wait("AXButton=取消编辑", "AXButton=保存", SEND, "AXTextArea")
    require(len(list(ui.lines("AXTextArea"))) == 1, "消息编辑框不唯一")
    flows.enter_text(ui, "AXTextArea", turn.question)
    ui.wait(SEND, condition=lambda: "[不可用]" not in next(ui.lines(SEND)))
    arm(ui, turn)
    ui.click("发送")


def turn(step, question, response):
    return LibraryTurn(step, question, {FLASH["model"]: response})


def first_question(ui, trial):
    topic = empty(ui)
    ui.send_case(trial, followup=True, model=ui.models[0])
    original, _ = completed(ui, trial, topic, 2)
    return topic, original


def single(ui, token, cases, first):
    topic, original = first_question(ui, first)
    if "edit-history" in cases:
        second = turn("edited", "唯一偶素数是多少？" + token, "唯一的偶素数是二" + token)
        edit(ui, second)
        edited, all_rows = completed(ui, second, topic, 4)
        a, b = all_rows[original["parentId"]], all_rows[edited["parentId"]]
        require(
            a["id"] != b["id"]
            and a["parentId"] is None
            and b["parentId"] is None
            and a["groupId"]
            and a["groupId"] == b["groupId"]
            and body(a) == first.question
            and all_rows[original["id"]] == original,
            "编辑覆盖了首轮问题、原回答或分支关系",
        )
        ui.wait(PREV, NEXT, "=~" + second.question)
        receipt = wire(ui)
        for button, hit, name in ((PREV, original, "previous"), (NEXT, edited, "next")):
            ui.press(button, 1)
            ui.wait("=~" + body(hit), condition=lambda: ui.state()["leaf"] == hit["id"])
            require(wire(ui) == receipt and ui.saved()[1] == all_rows, "切换问题引发请求或改变历史消息")
            take(ui, name, topic=topic_snapshot(ui, topic))
    return topic, original


def jump(ui, answer, label):
    home(ui)
    state = ui.state()
    query = body(answer)
    ui.press("打开全局搜索")
    ui.wait(flows.SEARCH, condition=lambda: "[焦点]" in next(ui.lines(flows.SEARCH)))
    flows.enter_text(ui, flows.SEARCH, query)
    ui.wait("AXList", "=~对话消息", "AXStaticText=~" + query)
    ui.press(*result_target(ui.tree, query))
    ui.wait("AXButton=打开", "=~" + query)
    require(ui.state() == state, "仅预览就修改了当前话题或分支")
    take(ui, label + "-preview", query=query)
    ui.press("打开")
    ui.wait(
        MATH,
        SEND,
        "=~" + query,
        absent=(flows.SEARCH,),
        timeout=12,
        condition=lambda: ui.state()["topic"] == answer["topicId"] and ui.state()["leaf"] == answer["id"],
    )
    require(ui.saved()[0] == answer, "跳转后命中的不是原始回答")
    take(ui, label + "-opened", query=query, target=answer["id"])


def topic_menu_anchor(ui, name, token):
    from revisit import ROW, topic_rows

    rows = topic_rows(ui.tree)
    if len(rows) != 2 or rows[0] != (name, True) or token not in rows[1][0] or rows[1][1]:
        return None
    # WebKit 把分组偏移计入行高，用相邻两行的起点排除行间空隙。
    first, second = [line for line in ui.lines("AXStaticText") if ROW.match(line)]
    groups = [
        line
        for line in ui.tree.split("AXWebArea", 1)[1].split(first, 1)[0].splitlines()
        if line.lstrip().startswith("AXGroup ")
    ]
    if not groups:
        return None
    group, selected, sibling = map(flows.frame, (groups[-1], first, second))
    left, top, width, height = group
    x, y, w, _ = selected
    if not (x < left + width / 2 < x + w and y < top + height / 2 < sibling[1] - 4):
        return None
    return len(groups), group, selected, sibling


def selected_menu(ui, topic, token, label):
    show_topics(ui)
    name = topic_snapshot(ui, topic)["title"] + " 归档"
    flows.enter_text(ui, TOPIC_SEARCH, token)
    anchor, since = None, 0

    def ready():
        nonlocal anchor, since
        current = topic_menu_anchor(ui, name, token)
        if current != anchor:
            anchor, since = current, time.monotonic()
        # 滚动结束后，虚拟列表的行会短暂禁用指针事件，AX 位置此时已经稳定。
        return anchor is not None and time.monotonic() - since >= 0.3

    ui.wait(TOPIC_SEARCH, absent=("AXMenu",), condition=ready)
    require(ui.state()["topic"] == topic, "侧栏选中项与目标话题不符")
    stage = "rename" if label == "编辑对话名" else "archive"
    (ui.out / f"{stage}-target.ax").write_text(ui.tree)
    ui.action("show-menu", "AXGroup", anchor[0])
    reload_item = "AXMenuItem=Reload"
    ui.wait(condition=lambda: ui.has(reload_item) or (ui.has("=编辑对话名") and ui.has("=归档")))
    (ui.out / f"{stage}-menu.ax").write_text(ui.tree)
    if ui.has(reload_item):
        ui.ax("escape")
        ui.wait(absent=(reload_item,))
        raise Missing("已关闭 WebKit 的 Reload 菜单，未执行话题操作")
    require(ui.state()["topic"] == topic, "打开菜单时选中话题发生变化")
    ui.press(flows.control(ui, label, ("AXMenuItem", "AXButton", "AXStaticText")))


def result_target(tree, text):
    """只匹配结果列表里的消息，避开同名输入值和搜索历史。"""
    depth = None
    hits = []
    counts = {}
    for line in tree.splitlines():
        indent = len(line) - len(line.lstrip())
        if depth is not None and indent <= depth:
            depth = None
        if line.lstrip().startswith("AXList "):
            depth = indent
        match = re.match(r'\s*(AXStaticText|AXButton|AXListBoxOption) ("(?:[^"\\]|\\.)*")', line)
        if match:
            name = json.loads(match[2])
            target = match[1] + "=" + name
            counts[target] = counts.get(target, 0) + 1
            if depth is not None and text in name:
                hits.append((target, counts[target]))
    require(len(hits) == 1, "未找到唯一匹配的全局搜索结果")
    return hits[0]


def open_restored(ui, saved):
    from revisit import topic_rows

    home(ui)
    sidebar = "AXStaticText=" + saved["title"] + " 归档"
    flows.enter_text(ui, TOPIC_SEARCH, saved["title"])
    ui.wait(sidebar, condition=lambda: len(topic_rows(ui.tree)) == 1)
    ui.press(sidebar)
    text = next(m["text"] for m in saved["messages"] if m["id"] == saved["leaf"])
    ui.wait(
        MATH,
        SEND,
        sidebar,
        "=~" + text,
        condition=lambda: "[已选]" in next(ui.lines(sidebar))
        and ui.state()["topic"] == saved["topic"]
        and ui.state()["leaf"] == saved["leaf"],
        timeout=12,
    )
    require(topic_snapshot(ui, saved["topic"]) == saved, "恢复后对话内容或选中分支发生变化")
    ui.action("set", TOPIC_SEARCH, value="")


def restore_index(tree, title):
    # WebKit flattens archive rows into a single group. Match the title to the
    # only restore button whose vertical bounds contain its centre.
    lines = [row.lstrip() for row in tree.splitlines()]
    names = [row for row in lines if row.startswith('AXStaticText "' + title + '" ')]
    require(len(names) == 1, "归档中没有唯一匹配的话题标题")
    x, y, w, h = flows.frame(names[0])
    buttons = [row for row in lines if row.startswith('AXButton "恢复" ')]
    found = []
    for index, row in enumerate(buttons, 1):
        left, top, width, height = flows.frame(row)
        if left > x + w and top < y + h / 2 < top + height and width > 0 and "[不可用]" not in row:
            found.append(index)
    require(len(found) == 1, "不能唯一定位目标话题行的恢复按钮")
    return found[0]


def archive(ui, topic, token, sibling):
    require(ui.state()["topic"] == topic, "选中话题与预期不符")
    title = "组合数学记录" + token
    original = topic_snapshot(ui, topic)
    require(original["title"] == original["messages"][0]["text"], "首问未生成标题或原标题被编辑覆盖")
    require(sibling["topic"] != topic and sibling["title"] == original["title"], "未建立两条同名话题")
    selected_menu(ui, topic, token, "编辑对话名")
    field = "AXTextField=输入新名称"
    ui.wait(field, "AXButton=保存", absent=("AXMenu",))
    flows.enter_text(ui, field, title)
    require(ui.state()["topic"] == topic, "重命名时切换了选中话题")
    ui.press("保存")
    sidebar = "AXStaticText=" + title + " 归档"
    wait_saved(ui, "改名", lambda: topic_snapshot(ui, topic)["title"] == title, sidebar, TOPIC_SEARCH, absent=(field,))
    before = topic_snapshot(ui, topic)
    require(before == dict(original, title=title), "改名改变了消息或选中分支")
    require(topic_snapshot(ui, sibling["topic"]) == sibling, "改名改变了同名话题")
    selected_menu(ui, topic, token, "归档")
    confirm = "AXButton=移至归档"

    def archived():
        return topic_snapshot(ui, topic)["archived"]

    ui.wait(condition=lambda: archived() or ui.has(confirm))
    if ui.has(confirm) and not archived():
        require(ui.state()["topic"] == topic, "确认归档时切换了话题")
        ui.press(confirm)
    wait_saved(ui, "归档", archived, *evidence.HOME, absent=(sidebar, confirm, "AXMenu"))
    require(topic_snapshot(ui, topic) == dict(before, archived=True), "归档改变了消息或选中分支")
    require(topic_snapshot(ui, sibling["topic"]) == sibling, "归档改变了同名话题")
    with flows.settings(ui):
        ui.press("归档")
        ui.wait("AXTabGroup=归档", "AXStaticText=" + title, "AXButton=恢复")
        take(ui, "archived", topic=topic)
        ui.wait("AXTabGroup=归档", "AXStaticText=" + title, "AXButton=恢复")
        require(archived(), "恢复前话题已移出归档")
        ui.press("恢复", restore_index(ui.tree, title))
        wait_saved(ui, "恢复", lambda: not archived(), "AXTabGroup=归档", absent=("AXStaticText=" + title,))
    open_restored(ui, before)
    take(ui, "restored", topic=before)


def delete_answer(ui, token):
    topic = empty(ui)
    trial = turn("delete-before", "仅删除这条回答" + token, "独立消息样本" + token)
    ui.send_case(trial, followup=True, model=ui.models[0])
    answer, messages = completed(ui, trial, topic, 2)
    question = messages[answer["parentId"]]
    before = wire(ui)
    confirm = "=确定要删除此消息吗？"
    ui.wait("=~" + trial.question, "=~" + body(answer), "AXButton=删除")
    require(
        len(list(ui.lines("AXButton=删除"))) == 2 and ui.state()["topic"] == topic, "只能删除当前独立样本中唯一的回答"
    )
    ui.press("删除", action_after(ui.tree, body(answer), "删除"))
    ui.wait(condition=lambda: ui.has(confirm) or ui.state()["leaf"] == question["id"])
    cancelled = ui.has(confirm)
    if cancelled:
        take(ui, "delete-confirm", answer=answer["id"])
        ui.press("取消")
        ui.wait("=~" + body(answer), absent=(confirm,))
        require(ui.saved()[1] == messages, "取消删除改变了历史记录")
        ui.press("删除", action_after(ui.tree, body(answer), "删除"))
        ui.wait(confirm, "AXButton=删除")
        require(len(list(ui.lines("AXButton=删除"))) == 1, "无法唯一定位弹窗内的删除按钮")
        ui.press("删除")
    ui.wait(
        SEND,
        "=~" + trial.question,
        absent=(confirm, "=~" + body(answer)),
        condition=lambda: ui.state()["leaf"] == question["id"],
    )
    require(ui.saved()[1] == {question["id"]: question} and wire(ui) == before, "删除回答时误删原问题或额外发送了请求")
    take(ui, "delete-after", topic=topic_snapshot(ui, topic), cancellationChecked=cancelled)
    return topic


def multi(ui, enabled):
    ui.wait(MULTI)
    if ('"1"' in next(ui.lines(MULTI))) != enabled:
        ui.press(MULTI)
        ui.wait(MULTI, condition=lambda: ('"1"' in next(ui.lines(MULTI))) == enabled)


def parallel(ui, token):
    topic = empty(ui)
    models = local_models(ui.server)
    require(all(m in ui.models for m in models), "缺少并排编辑回放模型")
    ui.press(flows.PICKER)
    multi(ui, False)
    flows.enter_text(ui, flows.MODEL, PAIR[0])
    flows.choose_model(ui, PAIR[0])
    ui.wait(SEND, flows.PICKER, condition=lambda: ui.state()["modelId"] == models[0]["id"])
    ui.press(flows.PICKER)
    multi(ui, True)
    flows.enter_text(ui, flows.MODEL, "library-")
    ui.wait(*("AXStaticText=~" + name for name in PAIR))
    ui.press(*flows.model_target(ui.tree, PAIR[1]))
    ui.wait(
        MULTI, condition=lambda: all(any("[已选]" in row for row in ui.lines("AXStaticText=~" + name)) for name in PAIR)
    )
    flows.dismiss(ui, flows.MODEL)
    first = LibraryTurn("multi-original", "并排计算原题" + token, dict(zip(PAIR, ("原解甲" + token, "原解乙" + token))))
    flows.enter_text(ui, "AXTextArea", first.question)
    ui.wait(SEND, condition=lambda: "[不可用]" not in next(ui.lines(SEND)))
    arm(ui, first)
    ui.click("发送")
    original, old = completed(ui, first, topic, 3)
    ui.wait(*("=~" + text for text in first.responses.values()))
    second = LibraryTurn("multi-edit", "并排计算新题" + token, dict(zip(PAIR, ("新解甲" + token, "新解乙" + token))))
    edit(ui, second)
    edited, revised = completed(ui, second, topic, 6)
    original_q = revised[original["parentId"]]
    edited_q = revised[edited["parentId"]]
    require(
        original_q["id"] != edited_q["id"] and original_q["groupId"] and original_q["groupId"] == edited_q["groupId"],
        "编辑后两条问题不在同级分支",
    )
    for key in (first, second):
        (question,) = [m for m in revised.values() if body(m) == key.question]
        children = [m for m in revised.values() if m["parentId"] == question["id"]]
        require(
            len(children) == 2
            and children[0]["groupId"]
            and children[0]["groupId"] == children[1]["groupId"]
            and {m["model"]["model"]: body(m) for m in children} == key.responses,
            "编辑后模型或回答串组",
        )
    require(all(revised[k] == m for k, m in old.items() if m["role"] == "assistant"), "原回答或用量已改变")
    ui.wait(*("=~" + text for text in second.responses.values()), "AXButton=重新生成")
    # 以显示顺序最后一条回答定位模型，避免把问题行的重新生成当作单路重试。
    name = max(PAIR, key=lambda key: ui.tree.index(second.responses[key]))
    target = second.responses[name]
    retry = LibraryTurn("multi-regenerate", second.question, {name: "单路重算" + token})
    ordinal = action_after(ui.tree, target, "重新生成")
    arm(ui, retry)
    ui.click("重新生成", ordinal)
    replacement, final = completed(ui, retry, topic, 7)
    require(
        replacement["parentId"] == edited_q["id"]
        and replacement["groupId"] == edited["groupId"]
        and all(final[k] == m for k, m in revised.items()),
        "重算覆盖了并排回答或改动了旧分支",
    )
    ui.wait("=~" + body(replacement))
    ui.press(flows.PICKER)
    multi(ui, False)
    flows.dismiss(ui, flows.MODEL)
    return topic


def action_after(tree, text, label):
    lines = tree.splitlines()
    prefix = 'AXButton "' + label + '"'
    buttons = [i for i, line in enumerate(lines) if line.lstrip().startswith(prefix)]
    marks = [i for i, line in enumerate(lines) if "AXStaticText " in line and text in line]
    require(len(marks) == 1, "目标回答不可见或不唯一")
    pos = marks[0]
    depth = len(lines[pos]) - len(lines[pos].lstrip())
    for start in range(pos - 1, -1, -1):
        indent = len(lines[start]) - len(lines[start].lstrip())
        if indent >= depth:
            continue
        depth = indent
        end = next(
            (i for i in range(pos + 1, len(lines)) if len(lines[i]) - len(lines[i].lstrip()) <= indent), len(lines)
        )
        found = [i for i in buttons if pos < i < end]
        if found:
            require(len(found) == 1, "无法将操作按钮唯一关联到目标内容")
            return buttons.index(found[0]) + 1
    raise Missing("目标回答没有可操作按钮")


def run(ui, cases=None):
    guard(ui)
    cases = set(cases or CASES)
    require(cases and cases <= set(CASES), "未知的助手或话题场景")
    token = "样本" + str(time.monotonic_ns())[-9:]
    topics = []
    result = dict(pid=int(ui.pid), executableMtimeNs=ui.build, cases=sorted(cases))
    if "assistant" in cases:
        result["assistant"] = assistant(ui)
    if cases & {"new-topic", "edit-history", "search-jump", "archive-restore"}:
        first = turn("first", "最小偶素数是多少？" + token, "偶素数为二" + token)
        if "archive-restore" in cases:
            other, _ = first_question(ui, turn("same-name", first.question, "另一个同名记录" + token))
            sibling = topic_snapshot(ui, other)
        topic, answer = single(ui, token, cases, first)
        topics.append(topic)
        response = wire(ui)
        if "search-jump" in cases:
            jump(ui, answer, "search")
            result["jump"] = dict(topic=topic, id=answer["id"])
        if "archive-restore" in cases:
            archive(ui, topic, token, sibling)
            require(topic_snapshot(ui, other) == sibling, "恢复改变了另一条同名话题")
            topics.append(other)
        require(wire(ui) == response, "浏览、检索或归档改变了请求次数")
    if "delete-answer" in cases:
        topics.append(delete_answer(ui, token))
    if "parallel-edit" in cases:
        topics.append(parallel(ui, token))
    home(ui)
    result["topics"] = [topic_snapshot(ui, key) for key in topics]
    write(ui.out / "library.json", result)


def verify_reopen(ui, before):
    guard(ui)
    path = Path(before) / "library.json"
    require(
        path.resolve() == path and path.is_relative_to(evidence.RESULTS) and path.stat().st_nlink == 1,
        "重开证据必须来自隔离资料目录",
    )
    result = json.loads(path.read_text())
    require(result["pid"] != int(ui.pid) and result["executableMtimeNs"] == ui.build, "需重开同版签名应用")
    for old in result["topics"]:
        require(old == topic_snapshot(ui, old["topic"]), "重开后消息内容、分支、用量或选中回答变化")
    if "assistant" in result:
        require(assistant_id(ui) == result["assistant"]["id"], "重开后助手或提示词发生变化")
        home(ui)
        ui.press("AXCheckBox=助手")
        ui.wait("AXCheckBox=~" + NAME)
        saved = result["assistant"]
        require(assistant_topic(ui, saved["id"]) == saved["topic"], "重开后助手话题缺失、重复或归属变化")
        take(ui, "reopened-assistant", assistant=saved)
        home(ui)
    if "archive-restore" in result["cases"]:
        saved, sibling = result["topics"][:2]
        require(saved["topic"] != sibling["topic"] and saved["title"] != sibling["title"], "同名话题未独立保存")
        open_restored(ui, sibling)
        take(ui, "reopened-same-name", topic=sibling)
        open_restored(ui, saved)
        take(ui, "reopened-archive", topic=saved)
        home(ui)
    if "jump" in result:
        target = result["jump"]
        (payload,) = rows(ui, "SELECT payload FROM message WHERE id=? AND topic_id=?", target["id"], target["topic"])
        jump(ui, json.loads(payload[0]), "reopened-search")
        home(ui)
    take(ui, "reopened", previousPid=result["pid"], topics=result["topics"])


def check():
    """校验已采集的 AX 树与公开回放输入。不启动窗口、数据库或服务器。"""
    sample = evidence.AX_FIXTURES
    if sample.is_dir():
        combined = (sample / "combined.ax").read_text()
        search = (sample / "search.ax").read_text()
        require(action_after(combined, "一组最优排列", "重新生成") == 2, "公开样本的回答操作顺序变化")
        require(action_after(combined, "一组最优排列", "删除") == 2, "公开样本的回答删除按钮位置变化")
        require(
            result_target(search, "矩形覆盖") == ("AXStaticText=矩形覆盖 数学家", 1), "公开样本的全局搜索结果结构变化"
        )
        require(
            '"打开全局搜索"' in combined
            and '"编辑助手: 数学家"' in combined
            and flows.SEARCH.partition("=")[2] in search,
            "原版入口或全局搜索控件名称变化",
        )
    case = LibraryTurn("multi-check", "只发送当前题", dict(zip(PAIR, ("甲", "乙"))))
    for name in PAIR:
        event, reply, _ = case.prepare(
            "chat",
            {},
            dict(
                model=name,
                stream=True,
                stream_options={"include_usage": True},
                messages=[dict(role="user", content=case.question)],
            ),
        )
        require(
            not case.failures and reply.text == case.responses[name] and event["libraryModel"] == name,
            "并排回放响应匹配错误",
        )
        case.finish(event, True)
    require(case.status()["requests"] == 2, "并排回放请求数错误")
    case.prepare(
        "chat",
        {},
        dict(
            model=PAIR[0],
            stream=True,
            stream_options={"include_usage": True},
            messages=[dict(role="assistant", content="旧分支"), dict(role="user", content=case.question)],
        ),
    )
    require(
        {f["check"] for f in case.failures} == {"one_call_per_model", "isolated_branch"}, "未拒绝串入旧记录和重复请求"
    )


if __name__ == "__main__":
    if sys.argv[1:] != ["--check"]:
        raise SystemExit("请使用 --check 或 renderer/live.py --run --suite library --reopen")
    check()
    print("资料专项离线检查通过")
