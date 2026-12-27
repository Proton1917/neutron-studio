"""在隔离 WKWebView 中核对复制按钮和选区事件的写入内容。系统剪贴板不参与。"""

from contextlib import closing, contextmanager
import json
import shutil
import sqlite3
from tempfile import mkdtemp
from pathlib import Path
import time

import web_messages as messages
from evidence import ENTRY, RESULTS, require, prepare
from sample import ANSWER, CODE, MARKDOWN, QUESTION
from web_panels import assert_hidden, node, q
from webview import CONTEXT, RUNNER, WebView

PURPOSE = "copy"
PLAIN = "text/plain"
HTML = "text/html"
USER = ".message-user .menubar button[aria-label=复制]"
ANSWER_BUTTON = ".message-assistant .menubar button[aria-label=复制]"
SOURCE = ".code-block [aria-label=复制源代码]"
TABLE = ".table-toolbar button[aria-label=复制]"

# 仅替换此窗口的浏览器剪贴板边界。选区通过独立的内存 DataTransfer 传递。
INSTALL = """
(()=>{
 const log=[],blocked=[];
 const deny=()=>{blocked.push('blocked');throw Error('Clipboard unavailable')};
 const writer={
  async writeText(text){log.push({method:'writeText',items:[{'text/plain':text}]})},
  async write(items){
   const captured=[];
   for(const item of items){
    const values={};
    for(const type of item.types)values[type]=await(await item.getType(type)).text();
    captured.push(values)
   }
   log.push({method:'write',items:captured})
  },
  read:deny,readText:deny
 };
 const api=navigator.clipboard;
 if(!api)return false;
 for(const [name,value] of Object.entries(writer)){
  Object.defineProperty(api,name,{value,writable:false,configurable:false})
 }
 Object.defineProperty(document,'execCommand',{value:deny});
 const check=()=>Object.keys(writer).every(k=>navigator.clipboard[k]===writer[k])&&document.execCommand===deny;
 for(const kind of ['copy','cut','paste'])document.addEventListener(kind,e=>{
  if(e.isTrusted){e.preventDefault();e.stopImmediatePropagation();blocked.push(kind)}
 },true);
 const capture=(r,reversed=false)=>{
  if(!check())throw Error('Missing memory writer');
  const s=getSelection();s.removeAllRanges();s.addRange(r);
  if(reversed)s.setBaseAndExtent(r.endContainer,r.endOffset,r.startContainer,r.startOffset);
  const selected=s.toString(),data=new DataTransfer();
  const e=new ClipboardEvent('copy',{clipboardData:data,bubbles:true,cancelable:true});
  if(e.clipboardData!==data)Object.defineProperty(e,'clipboardData',{value:data});
  if(e.clipboardData!==data||e.isTrusted)throw Error('Expected isolated copy event');
  r.startContainer.dispatchEvent(e);
  const values=Object.fromEntries([...data.types].map(type=>[type,data.getData(type)]));
  s.removeAllRanges();
  return {selected,prevented:e.defaultPrevented,values}
 };
 Object.defineProperty(window,'copyAudit',{value:{log,check,blocked,capture}});
 return check()
})()
""".replace("\n", " ")


@contextmanager
def session(*, line_numbers=False):
    profile = None

    def setup(folder):
        nonlocal profile
        profile = folder
        prepare(folder, "light")
        with closing(sqlite3.connect(folder / "neutron.sqlite3")) as db, db:
            db.execute("INSERT INTO records VALUES ('preferences','menu.presentation_mode',?)", (json.dumps("cherry"),))
            if line_numbers:
                db.execute("INSERT INTO records VALUES ('preferences','chat.code.show_line_numbers','true')")

    try:
        with WebView(PURPOSE, setup=setup, port=None) as view:
            assert_hidden(view)
            view.resize(1160, 780)
            view.wait("document.querySelectorAll('.katex').length===3 && !!document.querySelector('.composer-tiptap')")
            require(view.js(INSTALL), "无法在此窗口隔离系统写入")
            require(view.js("document.documentElement.dataset.rsMenuMode==='cherry'"), "仅支持内置菜单")
            if not view.js("!!document.querySelector('[data-ui*=topic-list]')"):
                messages.press(view, "话题")
            view.wait("!!document.querySelector('[data-ui*=topic-list]')")
            yield view
            require(view.js("copyAudit.check() && copyAudit.blocked.length===0"), "出现未预期的系统剪贴板操作")
    finally:
        if profile and profile.parent == CONTEXT and profile.resolve() == profile and profile.name.startswith("renderer-probe-copy-"):
            shutil.rmtree(profile)


def control(view, selector):
    assert_hidden(view)
    require(view.js("copyAudit.check() && copyAudit.blocked.length===0"), "剪贴板隔离失效")
    count = view.js("copyAudit.log.length")
    view.wait("!!(" + selector + ")")
    require(view.press(selector), "未能操作复制入口")
    view.wait(f"copyAudit.log.length>{count}", timeout=6)
    rows = view.js(f"copyAudit.log.slice({count})")
    require(len(rows) == 1 and len(rows[0]["items"]) == 1, "单次复制写入数量异常")
    return rows[0]


def select(view, js, reverse=False):
    return view.js("(()=>{const r=document.createRange();" + js + ";return copyAudit.capture(r," + q(reverse) + ")})()")


def select_code(view, start, end, reverse=False):
    js = """
    const point=(index,offset)=>{
      const row=document.querySelector('.code-viewer [data-source-line="'+index+'"] .line-content');
      const nodes=document.createTreeWalker(row,NodeFilter.SHOW_TEXT);
      for(let n=nodes.nextNode();n;n=nodes.nextNode()){
        if(offset<=n.length)return [n,offset];
        offset-=n.length
      }
      throw Error('Offset outside row')
    };
    r.setStart(...point(%d,%d));r.setEnd(...point(%d,%d))
    """ % (*start, *end)
    return select(view, js.replace("\n", " "), reverse)


def plain(view, css, expected):
    data = control(view, node(css))
    require(data == {"method": "writeText", "items": [{PLAIN: expected}]}, f"{css} 纯文本内容或格式不符")
    return data


def selected_math(view, source, expected, tex):
    record = select(view, source)
    data = record["values"]
    require(record["prevented"] and set(data) == {PLAIN, HTML} and data[PLAIN] == expected,
            "公式选区未还原为 TeX 或缺少 HTML")
    annotation = view.js("new DOMParser().parseFromString(" + q(data[HTML]) +
                         """,'text/html').querySelector('annotation[encoding="application/x-tex"]')?.textContent""")
    require(annotation == tex and "katex-html" in data[HTML], "富文本公式缺少 TeX 标注或渲染结果")
    return record


def math(view):
    data = dict(question=plain(view, USER, QUESTION), answer=plain(view, ANSWER_BUTTON, ANSWER))
    texts = ["5! = 120", r"\min_{\pi \in S_5} R(\pi) = 7", "(1, 3, 5, 2, 4)"]
    formulas = view.js("""[...document.querySelectorAll('.message-assistant .katex')].map(e=>({
      source:e.querySelector('annotation').textContent,
      display:!!e.closest('.katex-display')
    }))""".replace("\n", " "))
    require([f["source"] for f in formulas] == texts, "公式原文不符")
    for index, formula in enumerate(formulas):
        source = "r.selectNode(document.querySelectorAll('.message-assistant .katex')[" + str(index) + "])"
        tex = formula["source"]
        fence = "$$" if formula["display"] else "$"
        formula["copy"] = selected_math(view, source, fence + tex + fence, tex)
    data["formulas"] = formulas
    data["mixed"] = selected_math(view, "r.selectNodeContents(document.querySelector('.message-assistant .markdown p'))",
                                  "共有 $5! = 120$ 种排列。逐一比较后，最少需要 7 个矩形。", texts[0])
    return data


def markdown(view):
    messages.open_topic(view, "markdown", "计算过程")
    whole = plain(view, ANSWER_BUTTON, MARKDOWN)
    table = control(view, node(TABLE))
    values = table["items"][0]
    require(table["method"] == "write" and set(values) == {PLAIN, HTML}
            and values[PLAIN] == MARKDOWN[MARKDOWN.index("|"):], "表格应单独保留 Markdown 与 HTML 两种格式")
    cells = view.js("[...new DOMParser().parseFromString(" + q(values[HTML]) +
                    ",'text/html').querySelectorAll('tr')].map(r=>[...r.cells].map(c=>c.textContent))")
    require(cells == [["边长", "空格数", "非空格数"], ["4", "4", "12"], ["5", "5", "20"]], "表格单元格不符")
    return dict(message=whole, table=table, cells=cells)


def code(view, *, numbered=False):
    messages.open_topic(view, "code", "可以逐一计数")
    view.wait("document.querySelector('.code-viewer')?.textContent.includes('print(count)')")
    messages.end(view)
    count = view.js("document.querySelectorAll('.code-viewer .line-number').length")
    require(count == (len(CODE.splitlines()) if numbered else 0), "代码行号设置与实际显示不符")
    source = plain(view, SOURCE, CODE)
    message = plain(view, ANSWER_BUTTON, "可以逐一计数。\n\n\x60\x60\x60python\n" + CODE + "\n\x60\x60\x60")
    lines = CODE.splitlines()
    selected = {}
    for name, (a, i), (b, j), reverse in (
        ("single", (5, 4), (5, 10), False), ("multiline", (0, 6), (5, 17), False),
        ("reversed", (0, 6), (5, 17), True), ("full", (0, 0), (len(lines) - 1, len(lines[-1])), False)
    ):
        value = select_code(view, (a, i), (b, j), reverse)
        expected = lines[a][i:j] if a == b else "\n".join([lines[a][i:], *lines[a+1:b], lines[b][:j]])
        require(value["prevented"] and value["values"] == {PLAIN: expected}, "代码选区复制不符 " + name)
        selected[name] = value
    return dict(lineNumbers=count, source=source, message=message, selections=selected)


def formula_menu(view):
    messages.open_topic(view, "math", "最少需要")
    view.wait("document.querySelectorAll('.message-assistant .katex').length===3")
    assert_hidden(view)
    require(view.js("copyAudit.check() && document.documentElement.dataset.rsMenuMode==='cherry'"),
            "需要内置菜单与独立复制记录")
    before = view.js("copyAudit.log.length")
    cancelled = view.js("""(()=>{
      const el=document.querySelectorAll('.message-assistant .katex-html')[1];
      const rect=el.getBoundingClientRect();
      getSelection().removeAllRanges();
      if(getSelection().rangeCount)return false;
      return !el.dispatchEvent(new MouseEvent('contextmenu',{view:window,bubbles:true,cancelable:true,
       clientX:rect.x+5,clientY:rect.y+5,button:2}))
    })()""".replace("\n", " "))
    require(cancelled, "未打开应用内公式菜单")
    menu = """[...document.querySelectorAll('[role=menuitem]')].find(e=>e.innerText.trim()==='复制 LaTeX')"""
    view.wait("!!(" + menu + ")")
    view.js("""(()=>{performance.mark('copy-start');requestAnimationFrame(()=>performance.mark('copy-frame'));setTimeout(()=>performance.mark('copy-timer'),300)})()""")
    require(view.press(menu), "未选择复制 LaTeX")
    time.sleep(1)
    calls = view.js(f"copyAudit.log.slice({before})")
    marks = view.js("performance.getEntriesByType('mark').filter(e=>e.name.startsWith('copy-')).map(e=>[e.name,e.startTime])")
    if calls:
        require(calls == [{"method":"writeText","items":[{PLAIN:r"\min_{\pi \in S_5} R(\pi) = 7"}]}],
                "复制 LaTeX 包含了额外分隔符或其他公式")
    else:
        require(not any(name == "copy-frame" for name, _ in marks), "动画帧后仍未收到公式复制请求")
    return dict(command="复制 LaTeX", calls=calls, marks=marks, verified=bool(calls))


def main():
    dest = RESULTS / f"web-copy-{RUNNER.stat().st_mtime_ns}"
    require(dest.resolve() == dest, "证据目录不能经过链接")
    dest.mkdir(parents=True, exist_ok=True)
    output = Path(mkdtemp(prefix="session-", dir=dest))
    print(output, flush=True)
    with session() as view:
        info = dict(entry=ENTRY, hidden=True, signed=False, build=RUNNER.stat().st_mtime_ns,
                    pid=view.proc.pid, systemClipboard=False, nativePasteboardVerified=False)
        for stage in (math, markdown, code, formula_menu):
            observation = stage(view)
            (output / (stage.__name__ + ".json")).write_text(json.dumps(observation, ensure_ascii=False, indent=2))
            print(stage.__name__, "已核对" if observation.get("verified", True) else "菜单动作未到达复制接口", flush=True)
        info.update(buttonWrites=view.js("copyAudit.log.length"), blocked=view.js("copyAudit.blocked"))
    with session(line_numbers=True) as view:
        numbered = code(view, numbered=True)
        (output / "code-numbered.json").write_text(json.dumps(numbered, ensure_ascii=False, indent=2))
        info.update(numberedPid=view.proc.pid, numberedWrites=view.js("copyAudit.log.length"))
        print("带行号的源码和选区已核对", flush=True)
    (output / "summary.json").write_text(json.dumps(info, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
