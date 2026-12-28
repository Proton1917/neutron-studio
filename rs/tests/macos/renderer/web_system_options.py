"""在隔离的 WKWebView 中查看登录项、环境依赖和附件打开方式，不选择任何外部程序。"""

from contextlib import closing
import json
import os
from pathlib import Path
import shutil
import sqlite3
import time

from web_appearance import prepare, require
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "native-menu"
COMMAND_PATHS = ("/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin")


def settings(view, out, report):
    require(view.click("设置"), "找不到设置按钮。")
    view.wait("""!!document.querySelector('[data-ui~="settings.content"]')""")
    require(view.click("通用"), "无法打开通用设置。")
    view.wait('document.body.innerText.includes("隔离资料模式")')
    login = view.js("""(()=>{const row=document.querySelector("#setting-general-launch-onboot"),
      toggle=row.querySelector('[role="switch"]');
      return {label:row.innerText,checked:toggle.getAttribute("aria-checked"),disabled:toggle.disabled,
      notes:[...document.querySelectorAll("[role=status]")].map(e=>e.innerText).filter(Boolean)}})()""".replace("\n", " "))
    report["login"] = login
    require(login["checked"] == "false" and login["disabled"], "隔离资料不应允许修改登录项。")
    shutil.copyfile(view.capture("general"), out / "general.png")
    require(view.click("环境依赖"), "无法打开环境依赖。")
    ready = """document.querySelector('[data-ui~="settings.local-tools.list"][aria-busy="false"]')?.children.length>0"""
    rows = """[...document.querySelectorAll('[data-ui~="settings.local-tools.listitem"]')].map(e=>({
      name:e.querySelector("span[title]").title,path:e.querySelector("code")?.innerText||null,
      missing:e.innerText.includes("未找到可执行文件")}))""".replace("\n", " ")
    view.wait(ready)
    report["tools"] = view.js(rows)
    require({"bun", "uv", "rg", "node", "npx", "python3"} <= {r["name"] for r in report["tools"]}, "缺少常用工具。")
    for row in report["tools"]:
        name = row["name"]
        require(bool(name) and name.replace("-", "").isalnum(), "工具名无效。")
        candidates = (Path(folder) / name for folder in COMMAND_PATHS)
        path = next((str(p) for p in candidates if p.is_file() and os.access(p, os.X_OK)), None)
        require(row["path"] == path and row["missing"] == (path is None), "实际路径不符 " + name)
    require(view.press("""document.querySelector('[data-ui~="settings.local-tools"] button[aria-label="刷新"]')"""),
            "没有找到刷新按钮。")
    view.wait(ready)
    report["refreshMatched"] = view.js(rows) == report["tools"]
    require(report["refreshMatched"], "工具列表刷新后发生变化。")
    shutil.copyfile(view.capture("tools"), out / "tools.png")


def menu(view, out, report):
    require(view.js("document.hidden && document.documentElement.dataset.rsMenuMode==='cherry'"),
            "仅使用隐藏窗口的内置菜单。")
    require(view.line(":files") == "files", "文件库未打开。")
    row = """[...document.querySelectorAll('[data-ui~="files.row"]')].find(e=>e.innerText.includes("01.txt"))"""
    view.wait("!!(" + row + ")")
    view.wait("""!!document.querySelector('[data-ui~="files.row"][data-file-entry-id]')""")
    require(view.js("""(()=>{const el=(%s),r=el.getBoundingClientRect();return !el.dispatchEvent(
      new MouseEvent('contextmenu',{view:window,bubbles:true,cancelable:true,
      clientX:r.x+30,clientY:r.y+8,button:2}))})()""".replace("\n", " ") % row), "无法打开附件菜单。")
    labels = """[...document.querySelectorAll('[role=menuitem]')].map(e=>e.innerText.trim())"""
    picker = """[...document.querySelectorAll('[role=menuitem][aria-haspopup=menu]')].find(e=>e.innerText.trim()==='打开方式')"""
    try:
        view.wait("!!(" + picker + ")")
    finally:
        report["menu"] = view.js(labels)
        shutil.copyfile(view.capture("menu"), out / "menu.png")
    require("打开所在文件夹" in report["menu"] and any(s.startswith("在 ") and s.endswith(" 中打开") for s in report["menu"]),
            "默认程序或访达入口缺失。")
    require(view.press(picker), "无法展开打开方式。")
    report["alternatives"] = view.wait(labels + ".length-" + str(len(report["menu"])) + ">0 && " +
                                       labels + ".length-" + str(len(report["menu"])))
    require(view.js("document.hidden"), "窗口离开隐藏状态。")


def run():
    build = RUNNER.stat().st_mtime_ns
    out = CONTEXT / "rs-notes" / "renderer" / f"system-options-{build}-{time.time_ns()}"
    out.mkdir(parents=True)
    report = dict(runner=build, signed=False, passed=False)
    folder = None

    def seed(path):
        nonlocal folder
        folder = path
        prepare(path, "light")
        with closing(sqlite3.connect(path / "neutron.sqlite3")) as db, db:
            db.execute("INSERT INTO records VALUES ('preferences','menu.presentation_mode',?)", (json.dumps("cherry"),))

    try:
        with WebView(PURPOSE, setup=seed, port=None) as view:
            report.update(pid=view.proc.pid, hidden=view.js('document.hidden && location.origin==="tauri://localhost"'))
            require(report["hidden"], "非隔离隐藏视图。")
            view.wait('!!document.querySelector(".composer-tiptap")')
            settings(view, out, report)
            menu(view, out, report)
            db_path = view.profile / "neutron.sqlite3"
            with closing(sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True)) as db:
                report["writes"] = db.execute("""SELECT count(*) FROM records WHERE scope='external_tools'
                    OR (scope='preferences' AND key='app.launch_on_boot')""").fetchone()[0]
            require(report["writes"] == 0, "只读检查改变了登录项或工具关联。")
        report["exit"] = view.proc.returncode
        require(report["exit"] == 0 and RUNNER.stat().st_mtime_ns == build, "进程异常退出或探针已改变。")
        report["passed"] = True
    finally:
        (out / "result.json").write_text(json.dumps(report, ensure_ascii=False, indent=2))
        print(out, report.get("menu"), report.get("alternatives"))
        if folder and folder.parent == CONTEXT and folder.resolve() == folder and folder.name.startswith("renderer-probe-" + PURPOSE + "-") and folder.is_dir():
            shutil.rmtree(folder)


if __name__ == "__main__":
    run()
