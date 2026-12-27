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
  usePreference: (key: string) => [key === 'feature.quick_assistant.read_clipboard_at_startup']
}))
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }))

afterEach(() => {
  cleanup()
  window.dispatchEvent(new Event('pagehide'))
  clearMocks()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

test('菜单与快捷键共用一份临时会话，隐藏保留草稿，关闭后释放，保存成功再切换话题', async () => {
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
      if (command === 'read_records')
        return (input as { key?: string }).key ? null : { 'feature.quick_assistant.read_clipboard_at_startup': true }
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
  bridge.rpc('navigation.focus_or_open_conversation', ({ target }) => trace.push('open ' + target.conversationId))
  await runtime.start()
  const { PopupHost } = await import('@renderer/components/PopupHost')
  render(
    <>
      <textarea aria-label="主输入" defaultValue="保留草稿" />
      <PopupHost />
    </>
  )
  const main = screen.getByRole<HTMLTextAreaElement>('textbox', { name: '主输入' })
  main.focus()
  const shortcut = (event: KeyboardEventInit = {}) =>
    fireEvent.keyDown(document.activeElement!, { code: 'KeyE', key: 'e', metaKey: true, ...event })
  const openMenu = async () =>
    act(async () => {
      await emit('desktop-action', 'quick')
    })
  const input = () => within(screen.getByRole('dialog')).getByRole<HTMLInputElement>('textbox')
  expect(getPreference('feature.quick_assistant.read_clipboard_at_startup')).toBe(false)
  expect(shortcut()).toBe(true)
  await setPreference('feature.quick_assistant.enabled', true)
  expect(shortcut()).toBe(true)
  await setPreference('shortcut.quick_assistant.toggle', { binding: ['CommandOrControl', 'E'], enabled: true })
  expect(shortcut({ repeat: true })).toBe(true)
  expect(shortcut({ isComposing: true })).toBe(true)
  main.id = 'setting-shortcut-quick_assistant.toggle'
  expect(shortcut()).toBe(true)
  main.removeAttribute('id')
  expect(trace).toEqual([])
  expect(shortcut()).toBe(false)
  await screen.findByRole('dialog', { name: '快捷助手' }, { timeout: 5000 })
  await waitFor(() => expect(document.activeElement).toBe(input()))
  fireEvent.change(input(), { target: { value: '临时草稿' } })
  fireEvent.keyDown(input(), { key: 'Escape', code: 'Escape' })
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(document.activeElement).toBe(main)
  expect(main.value).toBe('保留草稿')
  await openMenu()
  expect(input().value).toBe('临时草稿')
  expect(trace).toEqual(['create 1'])
  const pin = screen.getByRole('button', { name: 'quickAssistant.tooltip.pin' })
  fireEvent.click(pin)
  fireEvent.pointerDown(main)
  expect(screen.getByRole('dialog')).toBeTruthy()
  fireEvent.click(pin)
  fireEvent.pointerDown(main)
  expect(screen.queryByRole('dialog')).toBeNull()
  await openMenu()
  fireEvent.click(screen.getByRole('button', { name: '结束临时会话' }))
  await waitFor(() => expect(trace).toEqual(['create 1', 'delete 1']))
  await openMenu()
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
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(trace).toEqual(['create 1', 'delete 1', 'create 2', 'persist 2', 'persist 2', 'title 2 问题', 'open 2'])
  expect(stream.sendMessage).toHaveBeenCalledOnce()
  await openMenu()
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
  await openMenu()
  expect(screen.queryByRole('dialog')).toBeNull()
  fireEvent.keyDown(document.body, { key: 'c', code: 'KeyC' })
  expect(writeText).toHaveBeenCalledOnce()
  expect(readText).not.toHaveBeenCalled()
  expect(stream.sendMessage).toHaveBeenCalledTimes(2)
}, 15000)
