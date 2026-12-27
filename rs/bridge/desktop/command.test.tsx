// @vitest-environment jsdom
import { emit } from '@tauri-apps/api/event'
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, render, screen } from '@testing-library/react'
import { useState } from 'react'
import { afterEach, expect, test, vi } from 'vitest'

import { install as installPreferences } from '../preferences'
import { createBridge } from '../runtime'
import { install } from './index'

afterEach(() => {
  cleanup()
  window.dispatchEvent(new Event('pagehide'))
  clearMocks()
  vi.unstubAllGlobals()
})

test('原生命令从实际 React 指令入口执行，表单草稿和禁用状态不受影响', async () => {
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  mockIPC(
    (command, input) => {
      if (command === 'read_records') return (input as { key?: string }).key ? null : {}
      if (command === 'get_settings')
        return {
          defaultModel: 'fixture',
          proxy: null,
          models: [{ id: 'fixture', model: 'fixture', protocol: 'chat', endpoint: 'https://example.invalid/v1' }]
        }
      if (command === 'library_index') return { topicId: 'math' }
      if (command === 'apply_window_appearance') return null
      throw new Error(command)
    },
    { shouldMockEvents: true }
  )
  const runtime = createBridge()
  installPreferences(runtime.bridge)
  install(runtime.bridge)
  await runtime.start()
  const { CommandProvider } = await import('@renderer/components/command/CommandProvider')
  const { useCommandHandler } = await import('@renderer/hooks/command')
  function Chat() {
    const [count, setCount] = useState(0)
    useCommandHandler('topic.create', () => setCount((c) => c + 1), { enabled: count === 0 })
    return (
      <>
        <textarea defaultValue="未发送证明" />
        <output>{count}</output>
      </>
    )
  }
  const { unmount } = render(
    <CommandProvider>
      <Chat />
    </CommandProvider>
  )
  const draft = screen.getByRole<HTMLTextAreaElement>('textbox')
  draft.focus()
  await act(async () => {
    await emit('desktop-action', 'new-topic')
  })
  expect(screen.getByRole('status').textContent).toBe('1')
  await act(async () => {
    await emit('desktop-action', 'new-topic')
  })
  expect(screen.getByRole('status').textContent).toBe('1')
  expect(draft.value).toBe('未发送证明')
  expect(document.activeElement).toBe(draft)
  unmount()
})
