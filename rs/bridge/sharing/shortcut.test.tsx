// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'

import { createBridge } from '../runtime'

afterEach(() => {
  cleanup()
  window.dispatchEvent(new Event('pagehide'))
  clearMocks()
  vi.unstubAllGlobals()
})

test('启用原版复制快捷键时只写一次，普通复制键不覆盖划选和草稿', async () => {
  const writes: unknown[] = []
  const runtime = createBridge()
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  Object.defineProperty(navigator, 'clipboard', { value: {}, configurable: true })
  mockIPC((command, input) => {
    if (command === 'read_records') {
      const { key, scope } = input as { key?: string; scope: string }
      if (key) return null
      return scope === 'preferences'
        ? {
            'shortcut.chat.message.copy_last': { binding: ['CommandOrControl', 'Shift', 'C'], enabled: true }
          }
        : {}
    }
    if (command === 'get_settings')
      return {
        defaultModel: 'test',
        proxy: null,
        models: [{ id: 'test', model: 'example', protocol: 'chat', endpoint: 'https://example.invalid/v1' }]
      }
    if (command === 'library_index') return { topicId: 'math' }
    if (command === 'apply_window_appearance') return null
    if (command === 'sharing_write') {
      writes.push(input)
      return null
    }
    throw new Error(command)
  })
  const prefs = await import('../preferences')
  const sharing = await import('./index')
  prefs.install(runtime.bridge)
  sharing.install(runtime.bridge)
  await runtime.start()
  const { preferenceService } = await import('@data/PreferenceService')
  await preferenceService.preloadAll()
  const { CommandProvider } = await import('@renderer/components/command/CommandProvider')
  const { useCommandHandler } = await import('@renderer/hooks/command')
  const { useMessagePlatformActions } =
    await import('@renderer/components/chat/messages/hooks/useMessagePlatformActions')
  function Chat() {
    const actions = useMessagePlatformActions()
    useCommandHandler('chat.message.copy_last', () => actions.copyText?.('最优值 $7$'))
    return <textarea defaultValue="未发草稿" />
  }
  render(
    <CommandProvider>
      <Chat />
    </CommandProvider>
  )
  const field = screen.getByRole<HTMLTextAreaElement>('textbox')
  field.focus()
  field.select()
  const key = { metaKey: true, key: 'c', code: 'KeyC' }
  fireEvent.keyDown(field, key)
  expect(writes).toEqual([])
  fireEvent.keyDown(field, { ...key, shiftKey: true })
  await waitFor(() => expect(writes).toEqual([{ data: { kind: 'text', text: '最优值 $7$' } }]))
  expect(field.value).toBe('未发草稿')
  expect([field.selectionStart, field.selectionEnd]).toEqual([0, field.value.length])
})
