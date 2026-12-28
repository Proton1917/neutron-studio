// @vitest-environment jsdom
import { emit } from '@tauri-apps/api/event'
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'

import type { ExecutionFinishEvent } from '@renderer/types/message'

import { install as installCapabilities } from '../capabilities'
import { getPreference, install as installPreferences, setPreference } from '../preferences'
import { createBridge } from '../runtime'
import { install } from './index'

const stream = vi.hoisted(() => ({
  finish: undefined as undefined | ((id: string, event: ExecutionFinishEvent) => void),
  status: 'done',
  stop: vi.fn(),
  sendMessage: vi.fn()
}))

vi.mock('@renderer/hooks/useTopicCompletion', () => ({
  useTopicCompletion: (_topicId: string, _executions: unknown, finish: typeof stream.finish) => {
    stream.finish = finish
  }
}))
vi.mock('@renderer/hooks/useTopicStreamStatus', () => ({
  useTopicStreamStatus: () => ({ activeExecutions: [], isPending: false, status: stream.status })
}))
vi.mock('@renderer/hooks/useStreamCommands', () => ({ useStreamCommands: () => stream }))
vi.mock('@renderer/hooks/useTopicSpeech', () => ({ useTopicSpeech: () => undefined }))
vi.mock('@renderer/hooks/useDictationEnabled', () => ({ useDictationEnabled: () => false }))
vi.mock('@renderer/hooks/useAssistant', () => ({ useAssistant: () => ({}) }))
vi.mock('@renderer/hooks/useModel', () => ({
  useDefaultModel: () => ({ quickModel: { id: 'fixture::test', name: '示例' } })
}))
vi.mock('@renderer/hooks/useTheme', () => ({ useTheme: () => ({ theme: 'light' }) }))
vi.mock('@renderer/components/Avatar/ModelAvatar', () => ({ default: () => null }))
vi.mock('@renderer/components/LanguageSelect', () => ({
  default: () => (
    <button type="button" aria-controls="quick-languages">
      目标语言
    </button>
  )
}))
vi.mock('@renderer/hooks/translate', () => ({ useTranslate: () => ({ cancel: vi.fn(), isTranslating: false }) }))
vi.mock('@renderer/components/quickAssistant/chat/ChatWindow', () => ({ default: () => null }))
vi.mock('@renderer/components/chat/messages/utils/messageListItem', () => ({
  toMessageListItem: (message: unknown) => message
}))
vi.mock('@renderer/services/voice', () => {
  const idle = { phase: 'idle' }
  return {
    voiceTargetManager: { bind: () => undefined, markCurrent: () => undefined },
    dictationService: { subscribe: () => () => undefined, getSnapshot: () => idle }
  }
})
vi.mock('@data/hooks/usePreference', () => ({
  usePreference: (key: string) => [key === 'feature.quick_assistant.read_clipboard_at_startup' && getPreference(key)]
}))
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }))

afterEach(() => {
  cleanup()
  delete document.documentElement.dataset.rsWindow
  window.dispatchEvent(new Event('pagehide'))
  clearMocks()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

function setup(label: 'quick' | 'main', clipboard?: string) {
  document.documentElement.dataset.rsWindow = label
  const actions: string[] = []
  let registered = false
  let conflicts: string[] = []
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    }
  )
  vi.spyOn(document, 'hasFocus').mockReturnValue(true)
  const readText = vi.fn()
  const writeText = vi.fn()
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { readText, writeText } })
  mockIPC(
    (command, input) => {
      if (command === 'read_records') return (input as { key?: string }).key ? null : {}
      if (command === 'quick_assistant') {
        const { action } = input as { action: { kind: string; id?: string; pinned?: boolean } }
        if (action.kind === 'sync') return { active: registered ? ['shortcut.quick_assistant.toggle'] : [], conflicts }
        actions.push([action.kind, action.id, action.pinned].filter((v) => v !== undefined).join(' '))
        return action.kind === 'clipboard' ? (clipboard ?? null) : null
      }
      if (command === 'get_settings')
        return {
          defaultModel: 'fixture',
          proxy: '',
          models: [{ id: 'fixture', model: 'test', protocol: 'chat', endpoint: 'https://example.invalid/v1' }]
        }
      if (command === 'library_index') return { topicId: 'main' }
      if (command === 'apply_window_appearance' || command === 'patch_records') return
      throw new Error(command)
    },
    { shouldMockEvents: true }
  )
  const runtime = createBridge()
  const { bridge } = runtime
  installPreferences(bridge)
  installCapabilities(bridge)
  install(bridge)
  return {
    runtime,
    actions,
    readText,
    writeText,
    setConflicts: (keys: string[]) => {
      conflicts = keys
    },
    setRegistered: () => {
      registered = true
    }
  }
}

test('热键关闭或录制时不唤起，系统注册成功后不重复处理本地按键，保存后由主窗口导航', async () => {
  const { runtime, actions, setRegistered } = setup('main')
  const opened: string[] = []
  runtime.bridge.rpc('navigation.focus_or_open_conversation', ({ target }) => opened.push(target.conversationId))
  await runtime.start()
  render(<textarea aria-label="主输入" defaultValue="保留草稿" />)
  const main = screen.getByRole<HTMLTextAreaElement>('textbox', { name: '主输入' })
  main.focus()
  const shortcut = (event: KeyboardEventInit = {}) =>
    fireEvent.keyDown(document.activeElement!, { code: 'KeyE', key: 'e', metaKey: true, ...event })
  const openMenu = async () =>
    act(async () => {
      await emit('desktop-action', 'quick')
    })
  expect(getPreference('feature.quick_assistant.read_clipboard_at_startup')).toBe(false)
  expect(shortcut()).toBe(true)
  await setPreference('feature.quick_assistant.enabled', true)
  expect(shortcut()).toBe(true)
  await act(async () => {
    await setPreference('shortcut.quick_assistant.toggle', { binding: ['CommandOrControl', 'E'], enabled: true })
  })
  expect(shortcut({ repeat: true })).toBe(true)
  expect(shortcut({ isComposing: true })).toBe(true)
  main.id = 'setting-shortcut-quick_assistant.toggle'
  expect(shortcut()).toBe(true)
  main.removeAttribute('id')
  expect(actions).toEqual([])
  expect(shortcut()).toBe(false)
  expect(actions).toEqual(['toggle'])
  setRegistered()
  await act(async () => {
    await setPreference('shortcut.quick_assistant.toggle', {
      binding: ['CommandOrControl', 'Shift', 'E'],
      enabled: true
    })
  })
  expect(shortcut({ shiftKey: true })).toBe(true)
  await openMenu()
  expect(actions).toEqual(['toggle', 'toggle'])
  await emit('quick-saved', { id: 'math', title: '证明' })
  await waitFor(() => expect(opened).toEqual(['math']))
  expect(main.value).toBe('保留草稿')
})

test('启动时已被占用的热键会在打开设置后显示冲突，换键后清除提示', async () => {
  const { runtime, setConflicts, actions } = setup('main')
  const key = 'shortcut.quick_assistant.toggle'
  setConflicts([key])
  await runtime.start()
  const events: boolean[] = []
  const stop = window.api.shortcut.onRegistrationConflict((event) => {
    if (event.key === key) events.push(event.hasConflict)
  })
  expect(events).toEqual([true])
  await act(async () => {
    await setPreference('feature.quick_assistant.enabled', true)
    await setPreference(key, { binding: ['CommandOrControl', 'E'], enabled: true })
  })
  fireEvent.keyDown(document.body, { code: 'KeyE', key: 'e', metaKey: true })
  expect(actions).toEqual([])
  setConflicts([])
  await setPreference(key, { binding: ['CommandOrControl', 'Shift', 'J'], enabled: true })
  await waitFor(() => expect(events).toEqual([true, false]))
  stop()
})

test('打开快捷窗时仅按用户开关请求剪贴板预览，关闭开关后清除预览', async () => {
  const { runtime, readText, actions } = setup('quick', '公开预览文字')
  runtime.bridge.rpc('ai.temporary_topic.create', () => ({ id: 'preview' }))
  runtime.bridge.rpc('ai.temporary_topic.delete', () => undefined)
  await runtime.start()
  const { QuickPanel } = await import('./panel')
  const mounted = render(<QuickPanel />)
  const shown = () =>
    act(async () => {
      await emit('quick-shown')
    })
  await shown()
  expect(actions).toEqual(['ready'])
  const key = 'feature.quick_assistant.read_clipboard_at_startup'
  await setPreference(key, true)
  mounted.rerender(<QuickPanel />)
  expect(actions).toEqual(['ready'])
  await shown()
  expect(await screen.findByText('公开预览文字')).toBeTruthy()
  await setPreference(key, false)
  mounted.rerender(<QuickPanel />)
  await shown()
  expect(screen.queryByText('公开预览文字')).toBeNull()
  expect(actions).toEqual(['ready', 'clipboard'])
  expect(readText).not.toHaveBeenCalled()
})

test('独立窗口隐藏保留草稿，关闭后释放，保存成功再切换话题', async () => {
  const { runtime, actions, readText, writeText } = setup('quick')
  const { bridge } = runtime
  const trace: string[] = []
  let next = 0
  bridge.rpc('ai.temporary_topic.create', () => {
    const id = String(++next)
    trace.push('create ' + id)
    return { id }
  })
  bridge.rpc('ai.temporary_topic.delete', ({ id }) => trace.push('delete ' + id))
  let reject = true
  bridge.rpc('ai.temporary_topic.persist', ({ id }) => {
    trace.push('persist ' + id)
    if (reject) throw new Error('保存失败')
  })
  bridge.data(/^\/topics\/(\d+)$/, ({ body }, [, id]) =>
    trace.push('title ' + id + ' ' + (body as { name: string }).name)
  )
  await runtime.start()
  await setPreference('feature.quick_assistant.read_clipboard_at_startup', true)
  const { QuickPanel } = await import('./panel')
  const mount = () => render(<QuickPanel />)
  const shown = () =>
    act(async () => {
      await emit('quick-shown')
    })
  const input = () => within(screen.getByRole('dialog')).getByRole<HTMLInputElement>('textbox')
  const first = mount()
  expect(actions).toEqual(['ready'])
  await shown()
  await waitFor(() => expect(document.activeElement).toBe(input()))
  fireEvent.change(input(), { target: { value: '临时草稿' } })
  fireEvent.keyDown(input(), { key: 'Escape', code: 'Escape' })
  expect(actions).toEqual(['ready', 'clipboard', 'hide'])
  await shown()
  expect(input().value).toBe('临时草稿')
  expect(trace).toEqual(['create 1'])
  const pin = screen.getByRole('button', { name: 'quickAssistant.tooltip.pin' })
  fireEvent.click(pin)
  expect(pin.getAttribute('aria-pressed')).toBe('true')
  fireEvent.click(pin)
  expect(actions.slice(-2)).toEqual(['pin true', 'pin false'])
  fireEvent.click(screen.getByRole('button', { name: '结束临时会话' }))
  expect(actions.at(-1)).toBe('close')
  first.unmount()
  await waitFor(() => expect(trace).toEqual(['create 1', 'delete 1']))
  const second = mount()
  await shown()
  expect(input().value).toBe('')
  fireEvent.change(input(), { target: { value: '问题' } })
  fireEvent.keyDown(input(), { key: 'Enter', code: 'Enter' })
  expect(stream.sendMessage).toHaveBeenCalledOnce()
  stream.status = 'awaiting-approval'
  act(() =>
    stream.finish!('exec', {
      attemptId: 1,
      userMessageId: 'u',
      message: { id: 'a', role: 'assistant', parts: [{ type: 'text', text: '答复' }] },
      isAbort: false,
      isError: false
    })
  )
  const save = screen.getByRole<HTMLButtonElement>('button', { name: '保存到话题' })
  expect(save.disabled).toBe(true)
  stream.status = 'done'
  fireEvent.change(input(), { target: { value: '继续' } })
  fireEvent.click(save)
  await screen.findByText('保存失败')
  expect(input().value).toBe('继续')
  expect(trace).toEqual(['create 1', 'delete 1', 'create 2', 'persist 2'])
  reject = false
  fireEvent.click(save)
  expect(screen.getByRole<HTMLButtonElement>('button', { name: '结束临时会话' }).disabled).toBe(true)
  await waitFor(() => expect(actions.at(-1)).toBe('saved 2'))
  second.unmount()
  expect(trace).toEqual(['create 1', 'delete 1', 'create 2', 'persist 2', 'persist 2', 'title 2 问题'])
  expect(stream.sendMessage).toHaveBeenCalledOnce()
  const third = mount()
  await shown()
  fireEvent.change(input(), { target: { value: '总结这段文字' } })
  for (let i = 0; i < 2; i++) fireEvent.keyDown(input(), { key: 'ArrowDown', code: 'ArrowDown' })
  fireEvent.keyDown(input(), { key: 'Enter', code: 'Enter' })
  act(() =>
    stream.finish!('summary', {
      attemptId: 2,
      userMessageId: 's',
      message: { id: 'b', role: 'assistant', parts: [{ type: 'text', text: '总结' }] },
      isAbort: false,
      isError: false
    })
  )
  expect(document.activeElement?.getAttribute('data-ui')).toBe('quick-assistant.view')
  fireEvent.keyDown(document.activeElement!, { key: 'Escape', code: 'Escape' })
  await waitFor(() => expect(document.activeElement).toBe(input()))
  expect(input().value).toBe('')
  expect(trace.slice(-3)).toEqual(['create 3', 'delete 3', 'create 4'])
  fireEvent.change(input(), { target: { value: '翻译这段文字' } })
  fireEvent.keyDown(input(), { key: 'ArrowDown', code: 'ArrowDown' })
  fireEvent.keyDown(input(), { key: 'Enter', code: 'Enter' })
  await screen.findByText('translate.any.language')
  const menu = document.createElement('div')
  menu.dataset.slot = 'popover-content'
  menu.id = 'quick-languages'
  document.body.append(menu)
  fireEvent.pointerDown(menu)
  expect(screen.getByRole('dialog')).toBeTruthy()
  menu.remove()
  fireEvent.keyDown(document.activeElement!, { key: 'c', code: 'KeyC' })
  fireEvent.keyUp(document.activeElement!, { key: 'c', code: 'KeyC' })
  expect(writeText).toHaveBeenCalledOnce()
  third.unmount()
  fireEvent.keyDown(document.body, { key: 'c', code: 'KeyC' })
  expect(writeText).toHaveBeenCalledOnce()
  expect(readText).not.toHaveBeenCalled()
  expect(stream.sendMessage).toHaveBeenCalledTimes(2)
}, 15000)
