import { fileURLToPath } from 'node:url'

const service = fileURLToPath(new URL('./mcp-math.py', import.meta.url))
const name = '数学工具'
const command = '/usr/bin/python3'
const args = '-B\n' + service

// Only use the isolated 2.3.5 driver. Never enable a previously configured server.
export async function run({ topic, settings, home, text, click, move, insert, press, sleep, capture, has, renderer }) {
  const quick = '#mcp-quick-create-form'
  const detail = '#mcp-settings-form'
  const row = '[data-slot="mcp-server-row"]'
  const tool = '[role="switch"][aria-label="启用工具: gcd"]'
  const active = 'button[role="switch"]:not(form *):not(table *)'
  const spin = detail + ' input[role="spinbutton"]'
  const exists = (selector) => '!!document.querySelector(' + JSON.stringify(selector) + ')'
  async function wait(check, reason) {
    for (let n = 0; n < 60; n++) {
      if (await renderer(check)) return
      await sleep(100)
    }
    throw Error('MCP ' + reason)
  }
  const ready = (selector) => wait(exists(selector), '未找到 ' + selector)
  async function hit(selector) {
    await ready(selector)
    await renderer(
      'document.querySelector(' + JSON.stringify(selector) + ').scrollIntoView({block:"nearest",behavior:"instant"})'
    )
    await sleep(80)
    await click(selector)
  }
  async function shot(key, note) {
    await move(460, 18)
    await capture(key, note)
  }
  async function verifyService() {
    const expected = [name, command, args]
    await wait(
      '["name","command","args"].every((k,i)=>document.getElementById("mcp-settings-form")?.elements.namedItem(k)?.value===' +
        JSON.stringify(expected) +
        '[i])',
      '当前服务与公开样本不符'
    )
  }
  async function reopen() {
    await hit('button[aria-label="返回"]:has(.lucide-arrow-left)')
    await ready(row)
    await text(name, row)
    await verifyService()
  }
  await topic('math')
  await settings()
  await hit('button:has(svg[data-ui="icons.mcp-logo"])')
  await ready('button:has(.lucide-plus):has(.lucide-chevron-down)')
  if (
    await renderer(
      '[...document.querySelectorAll(' + JSON.stringify(row) + ')].some(e=>e.innerText.includes("数学工具"))'
    )
  ) {
    throw Error('发现同名配置，停止创建。')
  }
  await shot('mcp', '全局设置。内置服务保留原版默认。')
  if (!has('mcp-stdio')) return home()
  await hit('button:has(.lucide-plus):has(.lucide-chevron-down)')
  await text('快速创建')
  await ready(quick + ' [name=command]')
  await shot('mcp-stdio', '添加 → 快速创建')
  const type = quick + ' [data-slot=select-trigger]'
  await hit(type)
  await text('可流式传输的 HTTP (streamableHttp)')
  await ready(quick + ' [name=baseUrl]')
  await shot('mcp-http', '选择流式 HTTP，未填写地址或发送请求。')
  if (!has('mcp-tools')) {
    await press('Escape')
    return home()
  }
  await hit(type)
  await text('标准输入 / 输出 (stdio)')
  for (const [field, value] of [
    ['name', name],
    ['command', command],
    ['args', args]
  ]) {
    await hit(quick + ' [name=' + field + ']')
    await insert(value)
  }
  await text('添加', '[role=dialog]')
  await verifyService()
  await hit(active + '[aria-checked=false]')
  await hit('[data-glass-choice=tools]')
  await ready(tool + '[aria-checked=true]')
  await hit('button[aria-label="Expand row"]')
  await ready('[data-schema-property="a"]')
  await shot('mcp-tools', '首次启用后展开 gcd。')
  await hit(tool)
  await ready(tool + '[aria-checked=false]')
  await reopen()
  await hit('[data-glass-choice=tools]')
  await ready(tool + '[aria-checked=false]')
  await shot('mcp-tool-disabled', '停用 gcd 后返回列表，重开详情核对。')
  await hit('[data-glass-choice=resources]')
  await text('运算次数 (math://stats)')
  await wait('document.body.innerText.includes(\'"calls": 0\')', '资源读取未完成')
  await shot('mcp-resource', '展开 math://stats 后读取本次会话计数。')
  await hit('[data-glass-choice=settings]')
  await hit(spin)
  await press('a', ['meta'])
  await insert('3')
  await press('Tab')
  await text('保存')
  await wait('!!document.querySelector("button:disabled:has(.lucide-save)")', '设置未保存')
  await reopen()
  await ready(spin + '[aria-valuenow="3"]')
  await hit(spin)
  await shot('mcp-timeout', '保存后重开详情，超时为 3 秒。')
  await hit(active + '[aria-checked=true]')
  await ready(active + '[aria-checked=false]')
  await reopen()
  await ready(active + '[aria-checked=false]')
  await shot('mcp-disabled', '停用服务，重开详情。')
  await verifyService()
  await text('删除')
  await wait('document.body.innerText.includes("确定要删除此服务器吗？")', '未进入删除确认')
  await text('删除', ':is([role=dialog],[role=alertdialog])')
  await wait(
    '!document.getElementById("mcp-settings-form") && !document.body.innerText.includes("数学工具")',
    '未清除样本服务'
  )
  await home()
}
