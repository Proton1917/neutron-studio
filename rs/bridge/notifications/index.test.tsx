// @vitest-environment jsdom
import { act, cleanup, render } from '@testing-library/react'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import type { NotificationPage } from '@shared/data/api/schemas/notifications'
import type { DataRequest } from '@shared/data/api/types'
import { ThemeMode } from '@shared/data/preference/preferenceTypes'
import type { NotificationRecord } from '@shared/data/types/notification'

import type { Message } from '../../src/types'

const db = vi.hoisted(() => ({
  records: {} as Record<string, Record<string, unknown>>,
  focused: true,
  active: false,
  system: [] as string[],
  messages: new Map<string, Message>()
}))

vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }))
vi.mock('@tauri-apps/api/core', () => ({
  async invoke(command: string, args: any) {
    switch (command) {
      case 'read_records':
        if (args.scope === 'providers')
          return { models: {}, order: [], providers: { openai: { id: 'openai', apiKeys: [] } } }
        return args.key ? (db.records[args.scope]?.[args.key] ?? null) : { ...db.records[args.scope] }
      case 'patch_records': {
        const rows = (db.records[args.scope] ??= {})
        for (const key of args.deletions) delete rows[key]
        Object.assign(rows, args.updates)
        return
      }
      case 'get_settings':
        return {
          models: [{ id: 'native', model: 'example', protocol: 'responses', endpoint: 'https://api.openai.com/v1' }],
          defaultModel: 'native',
          proxy: null
        }
      case 'apply_window_appearance':
        return
      case 'library_index':
        return {
          assistants: [],
          topicId: 'math',
          topics: [{ id: 'math', assistantId: 'a', title: '矩形覆盖', updatedAt: 1 }]
        }
      case 'message_data':
        return db.messages.get(args.request.id)
      case 'desktop_window':
        return db.focused
      case 'usage_records':
        return [
          {
            id: 'm',
            row: 1,
            sourceId: 'a',
            createdAt: Date.now(),
            configId: 'native',
            protocol: 'responses',
            modelId: 'example',
            usage: { input: 750, output: 150, cached: 0, reasoning: 0, cost: null },
            roundUsage: []
          }
        ]
      case 'show_notification':
        db.system.push(args.id)
        return
      default:
        throw new Error(command)
    }
  }
}))

async function start() {
  vi.resetModules()
  const { createBridge } = await import('../runtime')
  const runtime = createBridge()
  const prefs = await import('../preferences')
  const notices = await import('./index')
  const nav = await import('../desktop/navigation')
  prefs.install(runtime.bridge)
  notices.install(runtime.bridge)
  nav.installNavigation(runtime.bridge)
  window.api.ipcApi.on('navigation.conversation_ownership_requested', (input: any) => {
    void window.api.ipcApi.request('navigation.report_conversation_ownership', {
      requestId: input.requestId,
      ownsTarget: db.active
    })
  })
  await runtime.start()
  return notices
}

function data(path: string, method: DataRequest['method'] = 'GET', body?: unknown, params?: Record<string, unknown>) {
  return window.api.dataApi.request({ id: 'test', path: '/notifications' + path, method, body, params })
}

async function page(params?: Record<string, unknown>) {
  const response = await data('', 'GET', undefined, params)
  expect(response.status).toBe(200)
  return response.data as NotificationPage
}

function answer(id: string, status: Message['status'] = 'complete'): Message {
  const message: Message = {
    id,
    topicId: 'math',
    parentId: 'u',
    attemptId: id,
    role: 'assistant',
    groupId: null,
    model: null,
    createdAt: Date.now(),
    revision: 1,
    sequence: 1,
    status,
    finishReason: null,
    error: null,
    attachments: [],
    segments: [{ kind: 'text', text: '逐项检查。最优值为七。' }],
    usage: { input: 750, output: 150, cached: 0, reasoning: 0, cost: null },
    roundUsage: [],
    remainingRounds: 5,
    pro: null
  }
  db.messages.set(id, message)
  return message
}

beforeEach(() => {
  db.records = {
    preferences: { 'app.language': 'zh-CN' },
    library: {
      'topic:math': {
        createdAt: new Date(1).toISOString(),
        updatedAt: new Date(1).toISOString(),
        isNameManuallyEdited: false,
        orderKey: 'a0'
      }
    }
  }
  db.messages.clear()
  db.active = false
  db.focused = true
  db.system = []
  vi.spyOn(document, 'hasFocus').mockImplementation(() => db.focused)
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
})
afterEach(() => {
  cleanup()
  window.dispatchEvent(new Event('pagehide'))
  localStorage.clear()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

test('完成记录按同一轮去重，预览从原消息读取，激活定位正确回答并清除未读', async () => {
  const { onAnswer } = await start()
  expect((await data('/unread-count')).data).toEqual({ count: 0 })
  const presented: unknown[] = []
  window.api.ipcApi.on('notification.present', (row) => presented.push(row))
  await onAnswer(answer('part'), false, 'turn')
  await Promise.all([onAnswer(answer('answer'), true, 'turn'), onAnswer(answer('answer'), true, 'turn')])
  const { items } = await page()
  expect(items).toHaveLength(1)
  expect(items[0].target).toMatchObject({ kind: 'conversation', messageId: 'answer', replyPreview: '最优值为七。' })
  expect(presented).toEqual(items)
  expect(JSON.stringify(db.records.notifications)).not.toContain('最优值')
  expect((await data('/unread-count')).data).toEqual({ count: 1 })
  const opened: unknown[] = []
  window.api.ipcApi.on('navigation.conversation_focus_or_open_requested', (input: any) => {
    opened.push(input)
    void window.api.ipcApi.request('navigation.report_conversation_ownership', {
      requestId: input.requestId,
      ownsTarget: true
    })
  })
  expect(await window.api.ipcApi.request('notification.activate', { id: items[0].id })).toMatchObject({ ok: true })
  expect(opened).toMatchObject([{ target: { conversationId: 'math' }, messageId: 'answer' }])
  expect((await data('/unread-count')).data).toEqual({ count: 0 })
  expect(db.system).toEqual([])
})

test('分页游标、分类、过期、逐条已读、全部已读与忽略在重开后仍生效', async () => {
  const now = Date.now()
  const rows: NotificationRecord[] = ['system', 'system', 'usage', 'official'].map((category, i) => ({
    id: crypto.randomUUID(),
    eventKey: 'event-' + i,
    category: category as NotificationRecord['category'],
    kind: 'example',
    title: '提醒',
    message: '测试',
    createdAt: i === 3 ? now - 31 * 86400000 : now,
    readAt: null,
    dismissedAt: null,
    target: null
  }))
  db.records.notifications = Object.fromEntries(rows.map((row) => [row.id, row]))
  await start()
  const first = await page({ limit: 2 })
  const next = await page({ limit: 2, cursor: first.nextCursor })
  expect(new Set([...first.items, ...next.items].map((row) => row.id))).toHaveLength(3)
  expect((await page({ category: 'usage' })).items).toHaveLength(1)
  expect((await data('/' + rows[0].id, 'PATCH', { read: false })).status).toBe(400)
  await data('/' + rows[0].id, 'PATCH', { read: true })
  expect((await data('/unread-count')).data).toEqual({ count: 2 })
  await data('/' + rows[1].id, 'DELETE')
  expect((await data('/' + rows[1].id)).status).toBe(404)
  await data('/read-all', 'POST')
  window.dispatchEvent(new Event('pagehide'))
  await start()
  expect((await page()).items).toHaveLength(2)
  expect((await data('/unread-count')).data).toEqual({ count: 0 })
})

test('前台当前话题不发完成提示，取消与失败留已读记录，中心和系统偏好独立控制', async () => {
  const { onAnswer, purgeTopics } = await start()
  db.active = true
  await onAnswer(answer('live'))
  await onAnswer(answer('err', 'error'))
  await onAnswer(answer('cancelled', 'stopped'))
  expect((await page()).items).toHaveLength(2)
  expect((await data('/unread-count')).data).toEqual({ count: 0 })
  db.focused = false
  await onAnswer(answer('bg'))
  expect(db.system).toEqual([])
  await window.api.preference.set('app.notification.assistant.enabled', true)
  await onAnswer(answer('enabled'))
  expect(db.system).toHaveLength(1)
  await window.api.preference.set('app.notification.center.system.enabled', false)
  await onAnswer(answer('disabled'))
  expect(db.system).toHaveLength(1)
  await data('/read-conversation', 'POST', { conversationType: 'assistant', conversationId: 'math' })
  expect((await data('/unread-count')).data).toEqual({ count: 0 })
  await purgeTopics(['math'])
  expect((await page()).items).toHaveLength(0)
})

test('审批仅临时提示一次，原版通知接口按来源开关决定是否调用系统桥', async () => {
  const { onAnswer } = await start()
  const prompts: unknown[] = []
  window.api.ipcApi.on('notification.conversation', (item) => prompts.push(item))
  const row = answer('tool', 'approval')
  row.segments = [
    {
      kind: 'tool',
      call: { id: 'request', name: 'python_execute', arguments: {} },
      status: 'pending',
      approved: null,
      result: null,
      image: null,
      progress: null
    }
  ]
  await onAnswer(row)
  await onAnswer(row)
  expect(prompts).toMatchObject([{ kind: 'approval-request', meta: { conversationId: 'math' } }])
  expect((await page()).items).toHaveLength(0)
  const incoming = {
    id: 'backup',
    source: 'backup',
    title: '本地备份',
    message: '完毕',
    type: 'success',
    timestamp: Date.now()
  }
  await window.api.ipcApi.request('notification.send', incoming)
  expect(db.system).toEqual([])
  await window.api.preference.set('app.notification.backup.enabled', true)
  await window.api.ipcApi.request('notification.send', incoming)
  expect(db.system).toEqual(['app:backup'])
})

test('每日预算按实际用量累计且同一阈值周期仅提醒一次', async () => {
  const { onAnswer } = await start()
  db.active = true
  await window.api.preference.set('app.notification.daily_budget.tokens', 1000)
  await onAnswer(answer('a'))
  await onAnswer(answer('b'))
  expect((await page()).items).toMatchObject([{ category: 'usage', target: { kind: 'settings', tab: 'usage' } }])
  await window.api.preference.set('app.notification.daily_budget.threshold', 90)
  await onAnswer(answer('c'))
  expect((await page()).items).toHaveLength(2)
})

test('原版主题、自定义 CSS、缩放与重置快捷键保留原始入口', async () => {
  await start()
  const { preferenceService } = await import('@data/PreferenceService')
  await preferenceService.preloadAll()
  const { useCustomCss } = await import('@renderer/hooks/useCustomCss')
  const { ThemeProvider } = await import('@renderer/components/ThemeProvider')
  const { getAllShortcutDefaultPreferences } = await import('@renderer/hooks/command/useCommandShortcuts')
  function Style() {
    useCustomCss()
    return null
  }
  render(
    <ThemeProvider>
      <Style />
    </ThemeProvider>
  )
  await act(async () => {
    await window.api.preference.setMultiple({
      'ui.theme_mode': ThemeMode.dark,
      'ui.custom_css': 'body { font-size: 17px; }',
      'ui.theme_user.font_family': 'Songti SC'
    })
    await window.api.preference.set('shortcut.topic.create', { binding: [], enabled: false })
  })
  expect(document.documentElement.classList.contains('dark')).toBe(true)
  expect(document.documentElement.style.getPropertyValue('--app-user-font-family')).toContain('Songti SC')
  expect(document.getElementById('user-defined-custom-css')?.textContent).toContain('17px')
  await act(async () => {
    await preferenceService.setMultiple(getAllShortcutDefaultPreferences())
    await window.api.preference.set('ui.custom_css', '')
    await window.api.ipcApi.request('app.adjust_zoom', { delta: -0.1 })
  })
  expect(await window.api.preference.get('shortcut.topic.create')).toMatchObject({
    enabled: true,
    binding: ['CommandOrControl', 'N']
  })
  expect(document.getElementById('user-defined-custom-css')).toBeNull()
  expect(document.documentElement.style.getPropertyValue('--rs-page-zoom')).toBe('0.9')
})

test('临时会话先关闭后收到取消回执时，不提醒，也不写入通知历史', async () => {
  const { onAnswer } = await start()
  const { temporary, retainTemporaryRun, finishTemporaryRun } = await import('../library/state')
  const stamp = new Date().toISOString()
  temporary.set('math', { createdAt: stamp, updatedAt: stamp, orderKey: '', isNameManuallyEdited: false })
  await onAnswer(answer('quick-complete'))
  retainTemporaryRun('math')
  temporary.delete('math')
  await onAnswer(answer('late-stop', 'stopped'))
  await onAnswer(answer('late-error', 'error'))
  expect((await page()).items).toHaveLength(0)
  expect(db.system).toEqual([])
  finishTemporaryRun('math')
  await onAnswer(answer('normal'))
  expect((await page()).items).toMatchObject([{ target: { messageId: 'normal' } }])
})
