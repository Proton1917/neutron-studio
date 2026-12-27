// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, test, vi } from 'vitest'

import { install as installPreferences } from '../preferences'
import { createBridge } from '../runtime'
import { install, openLegacy } from './index'

afterEach(() => {
  cleanup()
  clearMocks()
  vi.unstubAllGlobals()
})

test('菜单在原版弹窗中只读展示记录，重复打开不叠加，关闭保留当前草稿', async () => {
  const user = userEvent.setup()
  const calls: string[] = []
  mockIPC((command) => {
    calls.push(command)
    if (command === 'legacy_assistants') return { wal: false, data: [{ id: 'a', name: '数学家' }] }
    if (command === 'legacy_topics') return { wal: false, data: [{ id: 'q', assistantId: 'a', name: '旧题' }] }
    if (command === 'legacy_messages')
      return {
        wal: false,
        data: {
          total: 1,
          pages: 1,
          branches: [],
          messages: [
            {
              id: 'r',
              createdAt: 10,
              role: 'assistant',
              model: '留档模型',
              status: 'success',
              parts: [
                {
                  kind: 'text',
                  text: '已保存的正文 [链接](https://example.invalid) ![图](https://example.invalid/image)'
                },
                {
                  kind: 'text',
                  text: '<img src="https://example.invalid/raw"><svg><image href="https://example.invalid/old" /></svg>'
                },
                {
                  kind: 'tool',
                  name: 'python_execute',
                  state: 'approval-requested',
                  input: '{"code":"print(42)"}',
                  output: null
                }
              ]
            }
          ]
        }
      }
    throw new Error('未授权操作')
  })

  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  const runtime = createBridge()
  installPreferences(runtime.bridge)
  install(runtime.bridge)
  const { PopupHost } = await import('@renderer/components/PopupHost')
  render(
    <>
      <textarea aria-label="当前对话" defaultValue="未发草稿" />
      <PopupHost />
    </>
  )
  const draft = screen.getByRole('textbox', { name: '当前对话' }) as HTMLTextAreaElement
  draft.focus()
  expect(calls).toEqual([])
  const closed = openLegacy()
  const repeat = openLegacy()
  await user.click(await screen.findByRole('button', { name: '旧题' }))
  await screen.findByText('留档模型')
  const dialog = screen.getByRole('dialog', { name: '旧版资料（只读）' })
  expect(dialog.querySelector('img, image, a[href], iframe')).toBeNull()
  await user.click(screen.getByText('等待审批'))
  expect(dialog.textContent).toContain('print(42)')
  expect(screen.queryByRole('button', { name: /批准|运行|发送|删除/ })).toBeNull()
  await user.keyboard('{Escape}')
  await Promise.all([closed, repeat])
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  await waitFor(() => expect(document.activeElement).toBe(draft))
  expect(draft.value).toBe('未发草稿')
  expect(calls).toEqual(['legacy_assistants', 'legacy_topics', 'legacy_messages'])
})
