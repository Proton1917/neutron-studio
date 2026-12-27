"""通过原版话题列表定位公开样本和重开后同名的合成会话。"""

from contextlib import closing
import json
import re
import sqlite3
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
ROW = re.compile(r'^\s*AXStaticText ("(?:[^"\\]|\\.)* 归档") ')
STATUS = re.compile(r' (完成|错误|暂停|已暂停|已停止|生成中|等待审批|等待确认)$')


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def fixture(ui):
    path = ui.db
    require(path.resolve() == path and path.is_relative_to(ROOT / ".context") and path.stat().st_nlink == 1,
            "仅允许隔离的验收资料")
    return closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True))


def selection(ui):
    state = ui.state()
    return state["topic"], state["leaf"]


def topic_rows(tree):
    rows = []
    for line in tree.splitlines():
        match = ROW.match(line)
        if match:
            label = json.loads(match[1])
            rows.append((label, "[已选]" in line))
    return rows


def target(tree, topics, topic_id, active):
    rows = topic_rows(tree)
    index = [r[0] for r in topics].index(topic_id)
    require(rows, "话题列表尚未加载")
    starts = []
    for offset in range(len(topics) - len(rows) + 1):
        if all(((title or "新对话") in (label[:-3], STATUS.sub("", label[:-3])))
               and chosen == (tid == active)
               for (label, chosen), (tid, title) in zip(rows, topics[offset:])):
            starts.append(offset)
    if len(starts) > 1 and re.search(r'AXStaticText "今天" \[[^\n]+\n\s*AXStaticText ".* 归档"', tree):
        starts = [n for n in starts if n == 0]
    if len(starts) != 1 or not starts[0] <= index < starts[0] + len(rows):
        return None
    pos = index - starts[0]
    label = rows[pos][0]
    return "AXStaticText=" + label, sum(row[0] == label for row in rows[:pos + 1])


def press_topic(ui, topics, topic_id, active):
    import flows
    from library_flows import TOPIC_SEARCH

    visible = target(ui.tree, topics, topic_id, active)
    if visible:
        ui.press(*visible)
        return

    # 侧栏只挂载视口附近的话题。筛选后需核对完整结果，避免把另一条同名话题当成目标。
    query = (dict(topics)[topic_id] or "").strip()
    require(query, "目标话题没有可供筛选的标题")
    matches = [(tid, title) for tid, title in topics if query.lower() in (title or "").lower()]
    try:
        flows.enter_text(ui, TOPIC_SEARCH, query)
        ui.wait(TOPIC_SEARCH, condition=lambda: len(topic_rows(ui.tree)) == len(matches))
        choice = target(ui.tree, matches, topic_id, active)
        require(choice and ui.state()["topic"] == active, "不能唯一对齐筛选结果与已保存话题")
        ui.press(*choice)
        ui.wait(condition=lambda: ui.state()["topic"] == topic_id)
    finally:
        ui.action("set", TOPIC_SEARCH, value="")


def math_home(ui):
    """从当前助手回到数学家的矩形覆盖话题，不按含有更多菜单的助手整行。"""
    import evidence
    import flows
    from library_flows import MATH, SEND, TITLE, show_topics

    ui.preflight()
    ui.wait("AXButton=打开全局搜索")
    home = evidence.IDS["math"]
    if not ui.has(MATH):
        ui.press("打开全局搜索")
        ui.wait(flows.SEARCH, condition=lambda: "[焦点]" in next(ui.lines(flows.SEARCH)))
        result = "AXStaticText=矩形覆盖 数学家"
        if not ui.has(result):
            flows.enter_text(ui, flows.SEARCH, "矩形覆盖")
        ui.wait(result, timeout=10)
        ui.press(result)
        ui.wait(MATH, SEND, flows.THOUGHT, absent=(flows.SEARCH,),
                condition=lambda: ui.state()["topic"] == home, timeout=12)
        show_topics(ui)
    else:
        show_topics(ui)
        field = "AXTextField=搜索对话..."
        flows.enter_text(ui, field, "矩形覆盖")
        try:
            ui.wait(TITLE)
            if ui.state()["topic"] != home:
                ui.press(TITLE)
            ui.wait(MATH, SEND, flows.THOUGHT, condition=lambda: ui.state()["topic"] == home, timeout=12)
        finally:
            ui.action("set", field, value="")
    ui.wait(condition=lambda: len(topic_rows(ui.tree)) > 1)
    ui.idle()


def select_topic(ui, topic_id):
    from library_flows import MATH, show_topics

    ui.preflight()
    ui.wait("AXButton=打开全局搜索")
    if not ui.has(MATH):
        math_home(ui)
    with fixture(ui) as db:
        db.execute("BEGIN")
        row = db.execute("""SELECT t.assistant_id,t.active_leaf_id,m.payload FROM topic t JOIN assistant a ON a.id=t.assistant_id
                           JOIN message m ON m.id=t.active_leaf_id WHERE t.id=? AND t.archived=0 AND a.name='数学家'""",
                         (topic_id,)).fetchone()
        require(row, "找不到数学家助手的目标回答")
        assistant, leaf, payload = row
        topics = db.execute("SELECT id,title FROM topic WHERE assistant_id=? AND archived=0 ORDER BY updated_at DESC,id ASC",
                            (assistant,)).fetchall()
    if ui.state()["topic"] != topic_id:
        show_topics(ui)
        ui.wait(condition=lambda: bool(topic_rows(ui.tree)))
        active = ui.state()["topic"]
        if active != topic_id:
            press_topic(ui, topics, topic_id, active)
    message = json.loads(payload)
    text = "".join(p["text"] for p in message["segments"] if p["kind"] == "text")
    marker = next((s for s in ("一组最优排列", "最大公约数为 36", "分支 2", "分支 1") if s in text), "")
    markers = ("=~" + marker,) if marker else ()
    ui.wait(*markers, condition=lambda: selection(ui) == (topic_id, leaf), timeout=10)
    selected, _ = ui.saved()
    require(selected["id"] == leaf and selected["topicId"] == topic_id and selected["segments"] == message["segments"],
            "已选话题、活动分支或正文与重开前不符")
    return selected


def select_branch(ui, index):
    """在公开的“回答分支”中选择第一条或第二条回答。index 从 1 开始。"""
    import flows
    from library_flows import result_target

    require(index in (1, 2), "分支编号必须为 1 或 2")
    topic, leaf = selection(ui)
    with fixture(ui) as db:
        rows = db.execute("""SELECT m.id,m.parent_id,m.payload FROM topic t JOIN message m ON m.topic_id=t.id
                             WHERE t.id=? AND t.title='回答分支' AND m.role='assistant' ORDER BY m.rowid""",
                          (topic,)).fetchall()
    require(len(rows) == 2 and rows[0][1] == rows[1][1], "需先打开静态的回答分支话题")
    answer, _, payload = rows[index-1]
    phrase = ("逐行选择空格位置", "每个排列对应一个置换矩阵")[index-1]
    require(phrase in json.loads(payload)["segments"][0]["text"], "分支正文与样本不符")
    if leaf != answer:
        ui.wait("AXButton=打开全局搜索")
        page = "上一页" if index == 1 else "下一页"
        if ui.has("AXButton=" + page):
            ui.press(page)
        else:
            ui.press("打开全局搜索")
            ui.wait(flows.SEARCH, condition=lambda: "[焦点]" in next(ui.lines(flows.SEARCH)))
            flows.enter_text(ui, flows.SEARCH, phrase)
            ui.wait("AXList", "=~对话消息", "AXStaticText=~" + phrase, timeout=10)
            ui.press(*result_target(ui.tree, phrase))
            ui.wait("AXButton=打开", "=~" + phrase)
            require(selection(ui) == (topic, leaf), "预览不应切换当前分支")
            ui.press("打开")
    ui.wait("=~" + phrase, absent=(flows.SEARCH,), timeout=12,
            condition=lambda: selection(ui) == (topic, answer))
    return answer
