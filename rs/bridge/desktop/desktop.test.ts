// @vitest-environment jsdom
import { emit } from '@tauri-apps/api/event'
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, expect, it, vi } from 'vitest'

import { IpcChannel } from '@shared/IpcChannel'

import { createBridge } from '../runtime'
import { install } from './index'
import { isConversationActive } from './navigation'

const zoom = vi.hoisted(() => ({ value: 0.9 }))
vi.mock('../preferences', () => ({
  getPreference: (key: string) => (key === 'app.zoom_factor' ? zoom.value : undefined),
  adjustZoom: async (delta: number, reset?: boolean) => {
    zoom.value = reset ? 1 : zoom.value + delta
  }
}))

afterEach(() => {
  window.dispatchEvent(new Event('pagehide'))
  clearMocks()
  zoom.value = 0.9
})

function setup() {
  const { bridge, start } = createBridge()
  install(bridge)
  return { start, api: window.api.ipcApi }
}

it('主窗口就绪前的设置请求只交付一次，拒绝外部地址和已移除的页面', async () => {
  const { api } = setup()
  const opened: unknown[] = []
  api.on('navigation.open_route_requested', (value) => opened.push(value))
  const ask = (path: string) => api.request('navigation.open_route_in_main', { path })
  await ask('/settings/provider')
  expect(opened).toEqual([])
  await api.request('navigation.protocol_dispatch_ready')
  await api.request('navigation.protocol_dispatch_ready')
  for (const path of ['//example.org', '/app/agents', '/app/chat/../agents', '/settings/about', '/app/launchpad'])
    await ask(path)
  await ask('/app/chat?topicId=math')
  expect(opened).toEqual([{ to: '/settings/provider' }, { to: '/app/chat?topicId=math' }])
})

it('冷启动导航保留到对应窗口确认，已送达的请求不随就绪事件重复执行', async () => {
  const { api } = setup()
  const opened: unknown[] = []
  api.on('navigation.open_route_requested', (value) => opened.push(value))
  await api.request('navigation.open_route_in_main', { path: '/settings/provider' })
  const initial = (await api.request('window.get_init_data')) as { data: { requestId: number } }
  expect(initial).toMatchObject({ ok: true, data: { kind: 'navigation', to: '/settings/provider' } })
  await api.request('navigation.protocol_dispatch_ready')
  await api.request('navigation.ack_open_route', { requestId: initial.data.requestId + 1 })
  expect(await api.request('window.get_init_data')).toEqual(initial)
  await api.request('navigation.ack_open_route', { requestId: initial.data.requestId })
  expect(await api.request('window.get_init_data')).toEqual({ ok: true, data: null })
  expect(opened).toEqual([])
})

it('只有主窗口处于前台且实际打开指定话题时才判定为已读', async () => {
  const { api } = setup()
  let focused = true
  mockIPC((cmd) => {
    if (cmd !== 'desktop_window') throw new Error(cmd)
    return focused
  })
  const off = api.on('navigation.conversation_ownership_requested', (payload) => {
    const { target, requestId } = payload as { target: { conversationId: string }; requestId: string }
    void api.request('navigation.report_conversation_ownership', {
      requestId,
      ownsTarget: target.conversationId === 'math'
    })
  })
  expect(await isConversationActive('math')).toBe(true)
  expect(await isConversationActive('other')).toBe(false)
  focused = false
  expect(await isConversationActive('math')).toBe(false)
  off()
  focused = true
  expect(await isConversationActive('math')).toBe(false)
})

it('资料目录边界区分相同前缀、上级和内部目录', async () => {
  setup()
  mockIPC(() => ({ homePath: '/isolation' }))
  expect(await window.api.resolvePath('~/assistant/../math')).toBe('/isolation/math')
  expect(await window.api.isPathInside('~/math/topic', '~/math')).toBe(true)
  expect(await window.api.isPathInside('~/math', '~/math')).toBe(true)
  expect(await window.api.isPathInside('~/math/../math-old', '~/math')).toBe(false)
})

it('重复打开同一消息只发一次，不同消息按前一个定位结果排队，失败可再次打开', async () => {
  const { api } = setup()
  const received: { requestId: string; messageId: string }[] = []
  api.on('navigation.conversation_focus_or_open_requested', (input) =>
    received.push(input as (typeof received)[number])
  )
  const ask = (messageId: string) =>
    api.request('navigation.focus_or_open_conversation', {
      target: { conversationType: 'assistant', conversationId: 'math' },
      title: '矩形',
      messageId
    })
  const first = ask('q1')
  const duplicate = ask('q1')
  const next = ask('q2')
  expect(received.map((item) => item.messageId)).toEqual(['q1'])
  const reply = (index: number, ownsTarget: boolean) =>
    api.request('navigation.report_conversation_ownership', {
      requestId: received[index].requestId,
      ownsTarget
    })
  await reply(0, true)
  expect(await Promise.all([first, duplicate])).toEqual([{ ok: true }, { ok: true }])
  expect(received.map((item) => item.messageId)).toEqual(['q1', 'q2'])
  await reply(1, false)
  expect(await next).toMatchObject({ ok: false })
  const retry = ask('q2')
  await reply(2, true)
  expect(await retry).toMatchObject({ ok: true })
})

it('右键菜单按页面缩放定位，子菜单选择保留身份，取消时不执行动作', async () => {
  setup()
  let choice: number | null = 1
  let sent: unknown
  mockIPC((cmd, args) => {
    if (cmd !== 'desktop_popup') throw new Error(cmd)
    sent = args
    return choice
  })
  const show = () =>
    window.api.command.showNativePopupMenu(
      {
        location: 'topic.context',
        items: [
          { type: 'command', label: '改名', command: 'topic.rename', enabled: true, shortcutLabel: '⌘T' },
          { type: 'separator' },
          {
            type: 'submenu',
            label: '选项',
            enabled: true,
            children: [{ type: 'custom', label: '勾选', id: 'custom-id', checked: true }]
          }
        ]
      },
      { x: 123, y: 45 }
    )
  expect(await show()).toEqual({ type: 'custom', id: 'custom-id' })
  expect(sent).toMatchObject({ point: { x: 111, y: 41 } })
  choice = 0
  expect(await show()).toEqual({ type: 'command', command: 'topic.rename' })
  choice = null
  expect(await show()).toBeUndefined()
})

it('外链策略拒绝本地协议和非法动作，引用只交付本窗口订阅者一次', async () => {
  const { api } = setup()
  const requests: unknown[] = []
  mockIPC((cmd, args) => {
    requests.push([cmd, args])
    return null
  })
  await expect(window.api.shell.openExternal('file:///etc')).rejects.toThrow()
  expect(await api.request('system.shell.open_website', 'obsidian://delete?vault=test')).toMatchObject({ ok: false })
  await window.api.shell.openExternal('https://example.org/notes', { activate: false })
  expect(requests).toEqual([['desktop_open', { url: 'https://example.org/notes', activate: false }]])
  const pasted: string[] = []
  const off = window.electron.ipcRenderer.on(IpcChannel.App_QuoteToMain, (_, text) => pasted.push(text))
  await window.api.quoteToMainWindow('矩形')
  off()
  await window.api.quoteToMainWindow('另一条')
  expect(pasted).toEqual(['矩形'])
})

it('原生菜单经过焦点元素分发，窗口全屏和移动事件到达原订阅入口', async () => {
  mockIPC(() => null, { shouldMockEvents: true })
  const { api, start } = setup()
  await start()
  const input = document.createElement('input')
  document.body.append(input)
  input.focus()
  const commands: string[] = []
  const windows: unknown[] = []
  input.addEventListener('neutron:menu-command', (event) => commands.push((event as CustomEvent).detail))
  api.on('window.fullscreen_changed', (value) => windows.push(value))
  window.electron.ipcRenderer.on('window:move', (_, coords) => windows.push(coords))
  for (const action of ['new-topic', 'search', 'toggle-sidebar', 'unknown']) await emit('desktop-action', action)
  await emit('desktop-action', 'app.zoom.in')
  expect(zoom.value).toBe(1)
  input.dispatchEvent(new KeyboardEvent('keydown', { key: '-', code: 'Minus', metaKey: true, bubbles: true }))
  expect(zoom.value).toBe(0.9)
  await emit('desktop-window', { kind: 'fullscreen', value: true })
  await emit('desktop-window', { kind: 'move', x: 80, y: 140 })
  input.remove()
  expect(commands).toEqual(['topic.create', 'app.search', 'app.sidebar.toggle'])
  expect(windows).toEqual([true, [80, 140]])
})
