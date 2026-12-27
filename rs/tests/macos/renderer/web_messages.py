"""在无窗口 WKWebView 对照公开消息样本。原始截图和测量记录保存在 .context 下。"""

import argparse
import json
import shutil
import subprocess
import sys
import time

from webview import CONTEXT, ROOT, RUNNER, WebView

sys.path[:0] = [str(ROOT / 'rs/tests' / path) for path in ('compare', 'compare/fixtures', 'macos/matrix')]
from evidence import IDS, REFERENCE, RESULTS, prepare, require, snapshot
from sample import CODE, QUESTION, THINKING, TOOL_CODE, TOPICS

SIZES = {1160: 780, 960: 600, 560: 480}
SCROLLER = "document.querySelector('[data-message-virtual-list-scroller]')"
LAST_ANSWER = ("[...document.querySelectorAll('.message-assistant .katex')].some(e => "
               "e.querySelector('annotation')?.textContent.endsWith('=1176') && getComputedStyle(e).visibility==='visible'"
               " && e.getBoundingClientRect().bottom>" + SCROLLER + ".getBoundingClientRect().top"
               " && e.getBoundingClientRect().top < document.querySelector('[data-ui~=\"chat.composer\"]').getBoundingClientRect().top)")
METRICS = r"""
(() => {
  const q = selector => document.querySelector(selector);
  const all = selector => Array.from(document.querySelectorAll(selector));
  function box(el) {
    if (!el) return null;
    const { x, y, width, height } = el.getBoundingClientRect();
    const { fontSize, lineHeight, fontFamily } = getComputedStyle(el);
    return [x, y, width, height, fontSize, lineHeight, fontFamily.split(',')[0]];
  }
  const frame = q('[data-message-virtual-list-scroller]');
  const top = frame.getBoundingClientRect().top;
  const bottom = q('[data-ui~="chat.composer"]')?.getBoundingClientRect().top ?? innerHeight;
  const visible = all('.message-user .message-content-container').flatMap(el => {
    const {top:y, bottom:b} = el.getBoundingClientRect();
    const m = el.textContent.match(/^第 (\d+) 轮/);
    return m && b > top && y < bottom && getComputedStyle(el).visibility==='visible' ? [[Number(m[1]), y]] : [];
  });
  return {
    viewport: [innerWidth, innerHeight], scale:devicePixelRatio, theme:document.body.className,
    hidden:document.hidden, frameTime:document.timeline.currentTime, elapsed:performance.now(),
    scroller:box(frame), bottom, visible, offset:frame.scrollTop,
    endGap:frame.scrollHeight-frame.clientHeight-frame.scrollTop, overflow:frame.scrollWidth-frame.clientWidth,
    user:box(q('.message-user .message-content-container')),
    assistant:box(q('.message-assistant .message-content-container')),
    answers:all('.message-assistant .message-content-container').map(box),
    disclosures:all('.message-assistant .neutron-disclosure-panel').map(e=>({
      opacity:Number(getComputedStyle(e).opacity),box:box(e),
      animations:e.getAnimations().map(a=>[a.animationName,a.currentTime])
    })),
    identity:box(q('.message-identity-pill')),thought:box(q('.thinking-effect')),
    heading:box(q('.markdown h3')), table:box(q('.markdown table')), codeBox:box(q('.code-viewer')),
    formulas:all('.katex').map(e=>[e.querySelector('annotation')?.textContent,box(e)]),
    actions:all('.menubar button[aria-label]').map(e=>e.ariaLabel),
    code:all('.code-block [aria-label]').map(e=>e.ariaLabel),
    tokens:q('.message-tokens')?.innerText,
    mathErrors:all('.katex-error').length
  }
})()
""".replace('\n', ' ')

PIXELS = r"""
const sharp = require('sharp')
const read = path => sharp(path).ensureAlpha().raw().toBuffer({resolveWithObject:true})
async function compare({before,after,area}) {
  const [a,b] = await Promise.all([read(before), read(after)])
  const { width, height } = a.info
  if (b.info.width !== width || b.info.height !== height) throw Error('两侧截图尺寸不同')
  function errors([x0,y0,x1,y1]) {
    let changed=0, sum=0, count=0, over16=0
    for(let y=y0;y<y1;y++) for(let x=x0;x<x1;x++) {
      const i=(y*width+x)*4
      let err=0
      for(let j=i;j<i+4;j++) err=Math.max(err,Math.abs(a.data[j]-b.data[j]))
      count++
      if(err>0) changed++
      if(err>16) over16++
      sum+=err
    }
    if(!count) throw Error('对照区域为空')
    return {count,changed,over16,meanMaxDelta:+(sum/count).toFixed(3)}
  }
  return {pixels:[width,height],full:errors([0,0,width,height]),area,reading:errors(area)}
}
(async()=>{for(const row of JSON.parse(require('fs').readFileSync(0,'utf8'))) console.log(JSON.stringify(await compare(row)))})()
"""


def press(view, label):
    require(view.click(label), '控件未找到：' + label)


def key(view, name):
    accepted = view.js("(()=>{const el=" + SCROLLER +
                       ";el.focus({preventScroll:true});return ['keydown','keyup'].map(type=>el.dispatchEvent("
                       "new KeyboardEvent(type,{bubbles:true,cancelable:true,key:'" + name + "',code:'" + name + "'})))})()")
    require(accepted[0] is False, name + ' 未被消息列表处理')


def open_topic(view, name, marker):
    topic = json.dumps(TOPICS[name])
    row = "[...document.querySelectorAll('[data-ui~=\\\"chat.topic-list\\\"] [role=option]')].find(e=>e.innerText.trim()===" + topic + ')'
    view.wait("!!(" + row + ")")
    view.js(row + ".scrollIntoView({block:'nearest',behavior:'instant'})")
    require(view.press(row), '找不到话题 ' + name)
    view.wait(SCROLLER + '?.innerText.includes(' + json.dumps(marker) + ')')
    view.wait("document.fonts.status==='loaded'")
    require(snapshot(view.profile / 'neutron.sqlite3')['topic'] == IDS[name], '话题切换未保存')


def end(view):
    key(view, 'End')
    view.wait("(()=>{const e=" + SCROLLER + ";return Math.abs(e.scrollHeight-e.clientHeight-e.scrollTop)<=2})()")


def scroll_to_round(view, number):
    # A DOM wheel event conveys user intent but has no native default action in a hidden WebView.
    target = json.dumps(f'第 {number} 轮。')
    return view.js("(()=>{const e=" + SCROLLER +
                   ",row=[...e.querySelectorAll('.message-user .message-content-container')].find(n=>n.textContent.startsWith(" +
                   target + "));if(!row)return null;const deltaY=row.getBoundingClientRect().top-e.getBoundingClientRect().top;" +
                   "e.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY}));"
                   "e.scrollBy({top:deltaY,behavior:'instant'});return deltaY})()")


def capture(view, out, label, topic, extra=None):
    time.sleep(.25)
    info = snapshot(view.profile / 'neutron.sqlite3')
    observed = view.js(METRICS)
    require(observed['hidden'] and view.js("location.origin==='tauri://localhost'"), '窗口状态或入口不符')
    require(info['topic'] == IDS[topic] and info['preferences']['app.zoom_factor'] == 1, '当前话题或缩放不符')
    require(info['preferences']['ui.theme_mode'] == observed['theme'], '当前主题与已保存状态不符')
    require(not observed['mathErrors'], '存在公式解析错误')
    width, height = observed['viewport']
    require(height == SIZES[width] and observed['scale'] == 2, '视口或像素倍率不符')
    name = f"{label}-{observed['theme']}-{width}"
    image = view.capture(name)
    require(snapshot(view.profile / 'neutron.sqlite3') == info, '采集期间话题或设置改变')
    shutil.copyfile(image, out / image.name)
    row = dict(name=name, topic=TOPICS[topic], preferences=info['preferences'], observed=observed,
               details=extra or {}, comparable=False)
    reference = REFERENCE / 'old' / (name + '.json')
    if reference.is_file():
        old = json.loads(reference.read_text())
        require(old['viewport'] == [width, height] and old['input'] == row['topic'] and
                old['theme'] == observed['theme'] and old['scale'] == 2, '基准与采集条件不符')
        source = old['observed']
        row['offsetFromOld'] = {
            k: [round(x-y, 3) for x,y in zip(observed[k][:4],source[k][:4])]
            for k in ('user','assistant','identity','thought') if source.get(k) and observed[k]
        }
        if topic != 'long':
            require([f[0] for f in observed['formulas']] == [f[0] for f in source['formulas']], '公式源文与基准不符')
        row['sameViewport'] = True
    print(name, '末尾距离', observed['endGap'], '横向溢出', observed['overflow'], '当前可见轮次', observed['visible'], flush=True)
    return row


def session(view, out, width):
    view.resize(width, SIZES[width])
    view.wait("document.querySelectorAll('.katex').length===3")
    require(view.js("document.querySelector('.message-user .message-content-container').innerText.trim()") == QUESTION, '题目不一致')
    if not view.js("!!document.querySelector('[data-ui*=topic-list]')"):
        press(view, '话题')
    view.wait("!!document.querySelector('[data-ui*=topic-list]')")
    rows = []

    def shot(label, topic=None, details=None):
        rows.append(capture(view, out, label, topic or label, details))

    shot('math')
    if width == 560:
        end(view)
    press(view, 'Thought (3 tokens)')
    view.wait(SCROLLER + '.innerText.includes(' + json.dumps(THINKING) + ')')
    shot('reasoning', 'math')
    press(view, 'Thought (3 tokens)')
    view.wait('!' + SCROLLER + '.innerText.includes(' + json.dumps(THINKING) + ')')

    open_topic(view, 'markdown', '计算过程')
    view.wait("document.querySelectorAll('.markdown table tr').length===3")
    require(view.js("document.querySelectorAll('.markdown ol li').length===2 && !!document.querySelector('.markdown blockquote')"), '引用或编号列表未显示')
    if width == 560:
        end(view)
    shot('markdown')

    open_topic(view, 'parallel', '偶素数')
    view.wait("document.querySelectorAll('.message-assistant').length===2")
    require(view.js(SCROLLER + ".innerText.includes('它只有两个正因数')"), '第二个回答缺失')
    if width == 1160:
        view.wait("(()=>{const b=document.querySelector('button[aria-label=删除分组回答]');if(!b)return false;"
                  "const r=b.getBoundingClientRect();return b.contains(document.elementFromPoint(r.left+r.width/2,r.top+r.height/2))})()")
    shot('parallel')
    view.js("[...document.querySelectorAll('.message-assistant')].at(-1).scrollIntoView({block:'nearest',inline:'start',behavior:'instant'})")
    view.wait("(()=>{const r=[...document.querySelectorAll('.message-assistant .markdown')].at(-1).getBoundingClientRect();" +
              "return r.left>=" + SCROLLER + ".getBoundingClientRect().left && r.left < innerWidth})()")
    shot('parallel-second', 'parallel')

    open_topic(view, 'tool', '1 次工具调用')
    shot('tool')
    require(view.press("document.querySelector('.thinking-effect').closest('button')"), '缺工具组入口')
    inner = "[...document.querySelectorAll('.message-assistant button')].find(e=>e.innerText.includes('python_execute'))"
    view.wait("!!" + inner)
    require(view.press(inner), '无法展开工具详情')
    view.wait(SCROLLER + '.innerText.includes(' + json.dumps(TOOL_CODE) + ')')
    view.wait(SCROLLER + ".innerText.includes('输出\\n120')")
    gap = view.js(METRICS)['endGap']
    if gap > 2:
        end(view)
    shot('tool-open', 'tool', {'beforeEnd': gap})
    require(view.press("document.querySelector('.thinking-effect').closest('button')"), '无法收起工具组')
    view.wait("!" + SCROLLER + ".innerText.includes('python_execute')")

    open_topic(view, 'code', '可以逐一计数')
    view.wait("!!document.querySelector('.code-viewer [data-source-line]')")
    start = view.js(METRICS)
    end(view)
    view.wait("document.querySelector('.code-viewer')?.textContent.includes('print(count)')")
    actual = view.js("[...document.querySelectorAll('.code-viewer [data-source-line] .line-content')].map(n=>n.textContent)")
    require(actual == CODE.splitlines(), '代码行和缩进与公开输入不一致')
    shot('code', details={'entryOffset':start['offset'],'entryGap':start['endGap'],'key':'End'})
    key(view,'Home')
    view.wait(SCROLLER+'.scrollTop===0')

    open_topic(view, 'long', '正整数的和')
    time.sleep(.35)
    initial = view.js(METRICS)
    end(view)
    view.wait(LAST_ANSWER)
    shot('long', details={'entryOffset':initial['offset'],'entryGap':initial['endGap'],'key':'End'})
    press(view, '跳转到第 24 轮对话')
    time.sleep(.6)
    middle = view.js(METRICS)
    reached = any(i == 24 for i, _ in middle['visible'])
    details = {'reachedByAnchor':reached, 'anchorOffset':middle['offset'], 'anchorVisible':middle['visible']}
    if not reached:
        shot('long-anchor', 'long', details)
        details = {**details, 'wheelDelta':scroll_to_round(view,24)}
    shot('long-scroll', 'long', details)
    rows[-1]['details']['afterScroll'] = any(i == 24 for i, _ in rows[-1]['observed']['visible'])
    key(view,'Home')
    view.wait(SCROLLER + ".scrollTop===0 && " + SCROLLER + ".innerText.includes('第 1 轮')")
    end(view)
    view.wait(LAST_ANSWER)
    rows[-1]['details']['homeEnd'] = view.js(METRICS)['visible']

    if width == 1160:
        open_topic(view,'code','可以逐一计数')
        press(view,'设置')
        view.wait("document.body.innerText.includes('外观')")
        press(view,'外观')
        toggle = "document.querySelector('#setting-appearance-code-collapsible button')"
        view.wait("!!"+toggle)
        view.js(toggle+".scrollIntoView({block:'center',behavior:'instant'})")
        press(view,'代码块可折叠')
        view.wait(toggle+".getAttribute('aria-checked')==='true'")
        press(view,'返回')
        view.wait("!!document.querySelector('.code-block [aria-label=展开]')")
        end(view)
        shot('code-collapsed','code',{'execution':False})
        require(view.press("document.querySelector('.code-block [aria-label=展开]')"),'展开代码失败')
        view.wait("!!document.querySelector('.code-block [aria-label=收起]')")
        end(view)
        expanded = view.js("document.querySelector('.code-block').clientHeight")
        require(view.press("document.querySelector('.code-block [aria-label=收起]')"),'收起代码失败')
        view.wait("!!document.querySelector('.code-block [aria-label=展开]')")
        folded = view.js("document.querySelector('.code-block').clientHeight")
        require(expanded > folded, '折叠后代码高度未减少')
        rows[-1]['details'].update(expanded=expanded,folded=folded)
    return rows


def measure(out, rows):
    pairs = []
    for row in rows:
        if not row.get('sameViewport'):
            continue
        obs = row['observed']
        x,y,w,h = obs['scroller'][:4]
        area = [round(n*2) for n in [x,y,x+w,min(y+h,obs['bottom'])]]
        image = row['name'] + '.png'
        pairs.append(dict(before=str(REFERENCE/'old'/image),after=str(out/image),area=area))
    if pairs:
        result = subprocess.run(['node','-e',PIXELS],cwd=ROOT,input=json.dumps(pairs),text=True,capture_output=True)
        require(result.returncode == 0,result.stderr[:400])
        matches = [row for row in rows if row.get('sameViewport')]
        numbers = result.stdout.splitlines()
        require(len(matches)==len(numbers),'像素对照结果不完整')
        for row, line in zip(matches,numbers):
            row['difference'] = json.loads(line)


def main():
    opts = argparse.ArgumentParser(description=__doc__)
    opts.add_argument('--width', nargs='+', type=int, choices=SIZES, default=list(SIZES))
    opts.add_argument('--theme', nargs='+', choices=['light','dark'], default=['light','dark'])
    opts.add_argument('--repeat', action='store_true', help='在独立目录复采，保留已有的原图和记录')
    args = opts.parse_args()
    build = RUNNER.stat().st_mtime_ns
    out = RESULTS / ('web-messages-' + str(build))
    if args.repeat:
        out = out / f'run-{time.time_ns()}'
    require(out.resolve()==out,'结果目录不能使用链接')
    out.mkdir(parents=True,exist_ok=True)
    for theme in args.theme:
        for width in args.width:
            profile = None

            def setup(path):
                nonlocal profile
                profile = path
                prepare(path,theme)

            try:
                require(RUNNER.stat().st_mtime_ns == build, '测试程序已更新，请分开保存新版本样本')
                with WebView('messages',setup=setup,port=None) as view:
                    rows = session(view,out,width)
                measure(out,rows)
                (out / f'{theme}-{width}.json').write_text(json.dumps(rows,ensure_ascii=False,indent=2)+'\n')
            finally:
                if profile and profile.parent == CONTEXT and profile.name.startswith('renderer-probe-messages-'):
                    shutil.rmtree(profile)
    print(out)


if __name__ == '__main__':
    main()
