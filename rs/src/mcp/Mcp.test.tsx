// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, test } from 'vitest'

import { Mcp } from './Mcp'

afterEach(() => {
  cleanup()
  clearMocks()
})

const service = {
  config: {
    name: '数学',
    endpoint: { type: 'stdio', command: '/usr/bin/python3', args: ['-B', 'math.py'] },
    timeoutSecs: 60
  },
  enabled: true,
  tools: [{ name: 'gcd', description: '', alias: 'mcp_math_gcd', parameters: {}, enabled: true }],
  resources: [{ uri: 'math://stats', name: '运算次数' }]
}

test('重新发现不会重新打开刚关闭的工具权限，保存后重开仍然关闭', async () => {
  const user = userEvent.setup()
  let servers = [service]
  mockIPC((cmd, args) => {
    if (cmd === 'mcp_servers') return structuredClone(servers)
    if (cmd === 'mcp_discover') return structuredClone(service)
    if (cmd === 'mcp_save') servers = (args as { list: typeof servers }).list
  })
  const view = render(<Mcp />)
  await user.click(await screen.findByRole('radio', { name: /工具/ }))
  await user.click(screen.getByRole('switch', { name: '启用 gcd' }))
  await user.click(screen.getByRole('switch', { name: '向模型提供工具' }))
  await user.click(screen.getByRole('button', { name: '重新发现' }))
  expect(screen.getAllByRole('switch', { checked: false })).toHaveLength(2)
  await user.click(screen.getByRole('radio', { name: '通用' }))
  await user.type(screen.getByRole('textbox', { name: '可执行文件' }), '.13')
  expect(screen.queryByRole('button', { name: '保存设置' })).toBeNull()
  await user.click(screen.getByRole('button', { name: '发现工具和资源' }))
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  view.unmount()
  render(<Mcp />)
  await user.click(await screen.findByRole('radio', { name: /工具/ }))
  expect(screen.getAllByRole('switch', { checked: false })).toHaveLength(2)
})

test('请求时限变更后提示保存，读取资源沿用新时限', async () => {
  const user = userEvent.setup()
  let servers = [service]
  mockIPC((cmd, args) => {
    if (cmd === 'mcp_servers') return servers
    if (cmd === 'mcp_save') servers = (args as { list: typeof servers }).list
    if (cmd === 'mcp_read') return { text: '读取时限 ' + servers[0].config.timeoutSecs }
  })
  render(<Mcp />)
  const timeout = await screen.findByRole('spinbutton', { name: '请求时限（秒）' })
  await user.clear(timeout)
  await user.type(timeout, '3')
  await user.click(screen.getByRole('radio', { name: /资源/ }))
  expect(screen.getByRole('button', { name: '保存后读取' }).matches(':disabled')).toBe(true)
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  await user.click(screen.getByRole('button', { name: '读取' }))
  await screen.findByText('读取时限 3')
})

test('通用设置还没保存时停用工具和服务立即生效，草稿仍可继续编辑', async () => {
  const user = userEvent.setup()
  let servers = [structuredClone(service)]
  mockIPC((cmd, args) => {
    if (cmd === 'mcp_servers') return structuredClone(servers)
    if (cmd === 'mcp_save') servers = (args as { list: typeof servers }).list
  })
  render(<Mcp embedded />)
  await user.click(await screen.findByRole('button', { name: '数学' }))
  const timeout = screen.getByRole('spinbutton', { name: '请求时限（秒）' })
  await user.clear(timeout)
  await user.type(timeout, '3')
  await user.click(screen.getByRole('radio', { name: /工具/ }))
  await user.click(screen.getByRole('switch', { name: '启用 gcd' }))
  expect(servers[0].tools[0].enabled).toBe(false)
  await user.click(screen.getByRole('switch', { name: '向模型提供工具' }))
  expect(servers[0].enabled).toBe(false)
  expect(servers[0].config.timeoutSecs).toBe(60)
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  expect(servers[0].config.timeoutSecs).toBe(3)
  expect(servers[0].tools[0].enabled).toBe(false)
  expect(servers[0].enabled).toBe(false)
})

test('停止资源请求后忽略迟到的结果，下一次读取仍可用', async () => {
  const user = userEvent.setup()
  let finish: ((result: { text: string; mimeType: string }) => void) | undefined
  let requestId = ''
  mockIPC((cmd, args) => {
    if (cmd === 'mcp_servers') return [service]
    if (cmd === 'mcp_read') {
      if (finish) return { text: '新内容', mimeType: 'text/plain' }
      requestId = (args as { id: string }).id
      return new Promise((resolve) => {
        finish = resolve
      })
    }
    if (cmd === 'mcp_stop' && (args as { id: string }).id === requestId)
      finish?.({ text: '旧内容', mimeType: 'application/xml' })
  })
  render(<Mcp />)
  await user.click(await screen.findByRole('radio', { name: /资源/ }))
  await user.click(screen.getByRole('button', { name: '读取' }))
  await user.click(await screen.findByRole('button', { name: '停止' }))
  expect(screen.queryByText('旧内容')).toBeNull()
  expect(screen.queryByText('application/xml')).toBeNull()
  await user.click(screen.getByRole('button', { name: '读取' }))
  await screen.findByText('新内容')
  expect(screen.getByText('text/plain')).toBeTruthy()
  expect(screen.getByRole('button', { name: '刷新' })).toBeTruthy()
})

test('同名服务不会在已有配置下执行新命令，改名后发现时忽略粘贴带来的空行', async () => {
  const user = userEvent.setup()
  const launches: string[][] = []
  mockIPC((cmd, args) => {
    if (cmd === 'mcp_servers') return [service]
    if (cmd === 'mcp_discover') {
      launches.push((args as typeof service).config.endpoint.args)
      return structuredClone(service)
    }
  })
  render(<Mcp />)
  await user.click(await screen.findByRole('button', { name: '新增' }))
  const name = screen.getByRole('textbox', { name: '服务名称' })
  await user.type(name, '数学 ')
  await user.type(screen.getByRole('textbox', { name: '可执行文件' }), '/usr/bin/python3')
  await user.type(screen.getByRole('textbox', { name: /启动参数/ }), '-B{Enter}math.py{Enter}')
  const discover = screen.getByRole('button', { name: '发现工具和资源' })
  await user.click(discover)
  expect(launches).toHaveLength(0)
  expect(screen.getByRole('alert').textContent).toContain('重复')
  await user.type(name, '2')
  await user.click(discover)
  expect(launches).toEqual([['-B', 'math.py']])
})

test('从设置列表停用再启用整个服务，快捷入口重开时仍保留单个工具的停用', async () => {
  const user = userEvent.setup()
  let servers = [{ ...service, tools: [{ ...service.tools[0], enabled: false }] }]
  mockIPC((cmd, args) => {
    if (cmd === 'mcp_servers') return structuredClone(servers)
    if (cmd === 'mcp_save') servers = (args as { list: typeof servers }).list
  })
  const view = render(<Mcp embedded />)
  const toggle = await screen.findByRole('switch', { name: /数学/ })
  await user.click(toggle)
  expect(servers[0].enabled).toBe(false)
  await user.click(toggle)
  view.unmount()
  render(<Mcp />)
  await user.click(await screen.findByRole('radio', { name: /工具/ }))
  expect(screen.getByRole('switch', { name: '向模型提供工具', checked: true })).toBeTruthy()
  expect(screen.getByRole('switch', { name: '启用 gcd', checked: false })).toBeTruthy()
})

test('展开工具能区分必填参数和可选参数，并能检查表格未显示的约束', async () => {
  const user = userEvent.setup()
  const parameters = {
    type: 'object',
    required: ['a', 'b'],
    properties: { a: { type: 'integer' }, b: { type: 'integer' }, delay: { type: 'number', minimum: 0 } }
  }
  mockIPC((cmd) => {
    if (cmd === 'mcp_servers') return [{ ...service, tools: [{ ...service.tools[0], parameters }] }]
  })
  render(<Mcp />)
  await user.click(await screen.findByRole('radio', { name: /工具/ }))
  await user.click(screen.getByRole('button', { name: 'gcd' }))
  expect(screen.getAllByRole('term').map((term) => term.textContent)).toEqual(['a必填', 'b必填', 'delay'])
  await user.click(screen.getByText('完整 JSON Schema'))
  const raw = screen.getByText(/"minimum"/).textContent!
  expect(JSON.parse(raw)).toEqual(parameters)
})
