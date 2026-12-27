"""离屏检查菜单事件打开的旧资料面板。只创建和读取工作树内的公开 SQLite 样本。"""

from contextlib import closing
import json
from pathlib import Path
import shutil
import sqlite3
import sys
import time

from webview import CONTEXT, ROOT, RUNNER, WebView

TESTS = ROOT / "rs/tests"
sys.path[:0] = [str(TESTS / path) for path in ("compare", "compare/fixtures", "macos/matrix")]
from evidence import IDS, prepare, require
from sample import thread

OUTPUT = CONTEXT / "rs-notes/renderer/web-legacy"
DIALOG = ".rs-legacy-dialog"
HISTORY = ".legacy-history"
DRAFT = "旧资料浏览期间保留的公开草稿"
OLD = "CherryStudio/Data/cherrystudio.sqlite"
CURRENT = "数学家（已更新）"
SECRETLESS_FILE = "方格测试附件内容仅存于隔离目录。"


def seed(profile):
    require(profile.parent == CONTEXT and profile.name.startswith("renderer-probe-legacy-")
            and profile.resolve() == profile and not profile.exists(), "只能生成全新的独立公开样本")
    prepare(profile, "light")
    path = profile / OLD
    path.parent.mkdir(parents=True)
    attachment = path.parent / "方格.txt"
    attachment.write_text(SECRETLESS_FILE)
    migrations = ROOT / "migrations/sqlite-drizzle"
    journal = json.loads((migrations / "meta/_journal.json").read_text())
    db = sqlite3.connect(path)
    try:
        db.executescript("PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=OFF;")
        # 仅应用旧资料查询所需的原始建表和话题迁移。
        for index in (0, 7, 47):
            tag = journal["entries"][index]["tag"]
            db.executescript((migrations / (tag + ".sql")).read_text())
        db.executescript((ROOT / "rs/core/src/legacy/fixture.sql").read_text())
        db.execute("UPDATE message SET data=json_set(data,'$.parts[1].url',?) WHERE id='question'", (attachment.as_uri(),))
        db.execute("""INSERT INTO topic(id,name,assistant_id,active_node_id,order_key,last_activity_at,created_at,updated_at)
                      VALUES ('long','求和练习','assistant','m96','a2',4,1,4)""")
        db.execute("""INSERT INTO message(id,parent_id,topic_id,role,status,siblings_group_id,created_at,updated_at,data)
                      VALUES ('base',NULL,'long','root','success',0,1,1,'{"parts":[]}')""")
        rows = thread("long", "long", 1797609600000)
        for i, row in enumerate(rows, 1):
            text = row["segments"][0]["text"]
            payload = json.dumps({"parts": [dict(type="text", text=text)]}, ensure_ascii=False)
            db.execute("""INSERT INTO message(id,parent_id,topic_id,role,status,siblings_group_id,created_at,updated_at,data)
                          VALUES (?,?,'long',?,'success',0,?,?,?)""",
                       (f"m{i}", "base" if i == 1 else f"m{i-1}", row["role"], row["createdAt"], row["createdAt"], payload))
        db.commit()
        require(db.execute("PRAGMA quick_check").fetchall() == [("ok",)], "合成库不可读")
        require(db.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",), "无法准备写入日志")
        db.execute("UPDATE assistant SET name=? WHERE id='assistant'", (CURRENT,))
        db.commit()
        return db
    except BaseException:
        db.close()
        raise


def image_of_files(profile):
    base = profile / "CherryStudio"
    require(base.resolve() == base and base.parent.parent == CONTEXT, "旧资料位置异常")
    files = {}
    for path in base.rglob("*"):
        require(path.resolve() == path, "旧资料不能链接到其他目录")
        if path.is_file():
            stat = path.stat()
            require(stat.st_nlink == 1, "旧资料文件不独立")
            files[str(path.relative_to(base))] = (stat.st_ino, stat.st_mtime_ns, path.read_bytes())
    return files


def main_topic(profile):
    path = profile / "neutron.sqlite3"
    require(path.resolve() == path and path.stat().st_nlink == 1, "新库路径异常")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute("""SELECT t.id,t.active_leaf_id,(SELECT count(*) FROM message)
                             FROM selection s JOIN topic t ON s.topic_id=t.id""").fetchone()


def node(selector):
    return "document.querySelector(" + json.dumps(selector) + ")"


def wait_text(view, text, selector=DIALOG):
    view.wait(f"{node(selector)}?.innerText.includes({json.dumps(text)})")


def press(view, selector):
    target = node(DIALOG + " " + selector)
    view.wait(f"!!{target} && !{target}.disabled && !!{target}.getClientRects().length")
    require(view.press(target), "控件未响应 " + selector)


def button(view, name):
    target = f"[...document.querySelectorAll('{DIALOG} button')].find(n=>n.innerText.trim()==={json.dumps(name)})"
    view.wait(f"!!{target} && !{target}.disabled && !!{target}.getClientRects().length")
    require(view.press(target), "未找到按钮 " + name)


def open_panel(view, owner):
    require(view.line(":legacy") == "legacy", "测试窗口未分发菜单事件")
    view.wait(f"[...document.querySelectorAll('.legacy select[aria-label=旧版助手] option')].some(n=>n.textContent==={json.dumps(owner)})")
    wait_text(view, "矩形覆盖", ".legacy-catalog")
    view.wait(f"document.querySelectorAll('{DIALOG}').length===1")


def capture(view, output, name, results):
    time.sleep(.32)
    state = view.js("""(()=>{
        const panel=document.querySelector('.rs-legacy-dialog'), pane=panel.querySelector('.legacy-history');
        const box=panel.getBoundingClientRect(), list=panel.querySelector('.legacy-catalog');
        const visible=n=>n.getClientRects().length>0;
        return {size:[innerWidth,innerHeight],theme:document.body.classList.contains('dark')?'dark':'light',
          rect:[box.left,box.top,box.right,box.bottom],overflow:panel.scrollWidth-panel.clientWidth,
          hidden:document.hidden,frameTime:document.timeline.currentTime,
          opacity:getComputedStyle(panel).opacity,visibility:getComputedStyle(panel).visibility,
          animation:getComputedStyle(panel).animationName,
          animations:panel.getAnimations().map(a=>({name:a.animationName,time:a.currentTime,state:a.playState})),
          bodyOverflow:(pane||list).scrollWidth-(pane||list).clientWidth,
          buttons:[...panel.querySelectorAll('button')].filter(visible).map(b=>b.ariaLabel||b.innerText.trim()),
          formulas:[...panel.querySelectorAll('.katex annotation')].map(f=>f.textContent),
          errors:panel.querySelectorAll('.katex-error').length,
          external:panel.querySelectorAll('img,iframe,image,a[href],video,audio,object').length,
          articles:pane?.querySelectorAll('article').length||0,
          branch:panel.querySelector('[aria-label=历史分支]')?.value,
          page:panel.querySelector('.legacy-pages span')?.innerText,
          zoom:getComputedStyle(document.documentElement).getPropertyValue('--rs-page-zoom'),
          text:panel.innerText.slice(0,600)};
    })()""".replace("\n", " "))
    state["pid"] = view.proc.pid
    results[name] = state
    if name in ("catalog-wal", "selected-tool", "narrow-dark") or state["opacity"] == "1":
        shutil.copyfile(view.capture(name), output / (name + ".png"))
    left, top, right, bottom = state["rect"]
    width, height = state["size"]
    require(min(left, top) >= -1 and right <= width+1 and bottom <= height+1
            and max(state["overflow"],state["bodyOverflow"]) <= 1, "面板横向溢出或超出窗口")
    require(not state["errors"] and not state["external"], "公式错误或出现外部资源")
    require(not any(any(word in label for word in ("运行", "批准", "重试", "删除", "重新生成", "继续生成"))
                    for label in state["buttons"]), "旧记录出现可执行操作")
    print(name, state["size"], state["theme"], state["articles"], state.get("branch"), flush=True)
    return state


def compare_files(profile, before):
    after = image_of_files(profile)
    require(before.keys() == after.keys(), "旧资料目录增删了文件")
    for name in before:
        require(before[name] == after[name], "旧资料内容、文件节点或时间发生变化 " + name)
    return {name: dict(inode=ino, mtimeNs=mtime, bytes=len(content), unchanged=True)
            for name, (ino, mtime, content) in before.items()}


def close_panel(view, keyboard=False):
    if keyboard:
        view.js("""document.activeElement.dispatchEvent(new KeyboardEvent('keydown',
                 {key:'Escape',code:'Escape',bubbles:true,cancelable:true}))""".replace("\n", " "))
    else:
        press(view, "[data-slot=dialog-close]")
    view.wait("!" + node(DIALOG))


def browse(view, folder, data, writer):
    states = data["states"]
    view.resize(1160, 780)
    view.wait("document.querySelector('.composer-tiptap') && document.body.innerText.includes('最少需要 7 个矩形')")
    require(view.text(DRAFT), "未能写入公开草稿")
    view.wait(f"{node('.composer-tiptap')}.innerText.trim()==={json.dumps(DRAFT)}")
    open_panel(view, "数学家")
    wait_text(view, "旧版仍有写入日志")
    wait_text(view, "已归档 · 已归档的独立话题")
    require(not view.js(f"{node(DIALOG)}.innerText.includes({json.dumps(CURRENT)})"), "读到了未写回主库的记录")
    capture(view, folder, "catalog-wal", states)
    button(view, "已归档 · 已归档的独立话题")
    wait_text(view, "这个话题还没有消息")
    capture(view, folder, "archived-empty", states)
    press(view, "[aria-label=返回话题列表]")
    button(view, "数学家")
    view.wait("!document.querySelector('.legacy-catalog').innerText.includes('已归档')")
    require(view.text("矩形", ".legacy input[type=search]"), "无法筛选话题")
    view.wait("document.querySelectorAll('.legacy-catalog nav:last-child button').length===1")
    button(view, "矩形覆盖")
    wait_text(view, "旧模型", HISTORY)
    press(view, ".msg-parts > .legacy-section > button.legacy-section-title")
    wait_text(view, "逐一枚举", HISTORY)
    press(view, ".msg-tool-title")
    for marker in ("方格.txt", "call-1", "print(7)", "stdout", "最少需要"):
        wait_text(view, marker, HISTORY)
    view.wait("document.querySelectorAll('.legacy-history .katex').length===2")
    info = capture(view, folder, "selected-tool", states)
    require(info["branch"] == "answer" and info["articles"] == 2 and "7" in info["formulas"], "原选分支或公式不符")
    require("file:" not in info["text"] and SECRETLESS_FILE not in info["text"], "显示了附件路径或文件内容")
    press(view, "[aria-label=下一分支]")
    wait_text(view, "请解释。", HISTORY)
    press(view, ".msg-tool-title")
    wait_text(view, "call-2", HISTORY)
    wait_text(view, "已取消", HISTORY)
    info = capture(view, folder, "other-branch", states)
    require(info["branch"] == "more" and info["articles"] == 3 and "已暂停" in info["text"], "暂停分支记录不符")
    press(view, "[aria-label=上一分支]")
    wait_text(view, "旧模型", HISTORY)
    press(view, "[aria-label=下一分支]")
    wait_text(view, "请解释。", HISTORY)
    data["walReader"] = compare_files(view.profile, data.pop("before"))
    # 只有测试写入端退出才写回上面的合成变更。分开核对写回前后两个只读时段。
    writer.close()
    data["before"] = image_of_files(view.profile)
    press(view, "[aria-label=刷新旧资料]")
    wait_text(view, CURRENT)
    wait_text(view, "旧模型", HISTORY)
    info = capture(view, folder, "refreshed", states)
    require(info["branch"] == "answer" and "写入日志" not in info["text"], "刷新未按旧库选中分支或日志未消失")
    press(view, "[aria-label=返回话题列表]")
    require(view.text("求和", ".legacy input[type=search]"), "无法替换筛选条件")
    button(view, "求和练习")
    wait_text(view, "共 96 条消息")
    wait_text(view, "第 48 轮。", HISTORY)
    info = capture(view, folder, "long-latest", states)
    require(info["articles"] == 40 and info["page"] == "3 / 3", "最新页内容或页码错误")
    press(view, "[aria-label=最早一页]")
    wait_text(view, "第 1 轮。", HISTORY)
    info = capture(view, folder, "long-earliest", states)
    require(info["articles"] == 16 and info["page"] == "1 / 3", "最早页消息数量或页码不符")
    button(view, "更晚")
    wait_text(view, "第 9 轮。", HISTORY)
    require(view.js("document.querySelectorAll('.legacy-history article').length") == 40, "中间页消息数量不符")
    press(view, "[aria-label=最新一页]")
    wait_text(view, "第 48 轮。", HISTORY)
    close_panel(view, keyboard=True)
    view.wait("document.activeElement.closest('.composer-tiptap')!==null")
    require(view.js(f"{node('.composer-tiptap')}.innerText.trim()") == DRAFT, "关闭后草稿发生变化")
    data["draftAndFocus"] = True
    import web_appearance as appearance
    appearance.settings(view)
    appearance.theme(view, "dark")
    appearance.back(view)
    view.resize(560, 480)
    open_panel(view, CURRENT)
    button(view, "矩形覆盖")
    wait_text(view, "旧模型", HISTORY)
    press(view, ".msg-tool-title")
    wait_text(view, "call-1", HISTORY)
    info = capture(view, folder, "narrow-dark", states)
    require(info["branch"] == "answer" and info["theme"] == "dark", "重开面板后的分支或主题不符")
    close_panel(view)
    require(main_topic(view.profile) == data["mainTopic"], "新库选择或消息数量发生变化")
    data["afterRefresh"] = compare_files(view.profile, data["before"])


def run():
    folder = OUTPUT / str(time.time_ns())
    require(folder.resolve() == folder, "验收目录不能经过链接")
    folder.mkdir(parents=True)
    profiles, writers = [], []
    binary = RUNNER.stat()
    data = dict(surface="WKWebView", entry="desktop-action legacy", runnerMtimeNs=binary.st_mtime_ns,
                states={}, functional=False, visual="待验")

    def setup(profile):
        profiles.append(profile)
        db = seed(profile)
        writers.append(db)
        require(not db.execute("PRAGMA foreign_key_check").fetchall(), "旧库存在无效引用")
        data["mainTopic"] = main_topic(profile)
        data["oldRows"] = db.execute("SELECT count(*) FROM message").fetchone()[0]
        require(data["oldRows"] == 102, "合成旧库记录数量有误")
        require(data["mainTopic"][0] == IDS["math"], "新库未选中公开数学样本")
        data["before"] = image_of_files(profile)

    print("证据", folder, flush=True)
    try:
        with WebView("legacy", setup=setup, port=None) as view:
            data["pid"] = view.proc.pid
            try:
                browse(view, folder, data, writers[0])
            except Exception as error:
                data["error"] = str(error)
                if view.proc.poll() is None:
                    data["panel"] = view.js("document.querySelector('.rs-legacy-dialog')?.innerText.slice(0,550)")
                raise
        require(view.proc.returncode == 0 and RUNNER.stat().st_mtime_ns == binary.st_mtime_ns, "进程或构建已变化")
        data["afterExit"] = compare_files(view.profile, data.pop("before"))
        data["functional"] = True
        if any(float(s["opacity"]) == 0 for s in data["states"].values()):
            data["visual"] = "离屏面板透明，实际可见窗口待验"
    finally:
        data.pop("before", None)
        for writer in writers:
            writer.close()
        for path in profiles:
            if path.parent == CONTEXT and path.name.startswith("renderer-probe-legacy-") and path.resolve() == path and path.is_dir():
                shutil.rmtree(path)
        (folder / "run.json").write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")


if __name__ == "__main__":
    run()
