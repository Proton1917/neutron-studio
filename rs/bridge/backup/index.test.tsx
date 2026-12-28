// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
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

test('备份与恢复仅在确认后请求原生面板，取消后保留窗口和草稿', async () => {
  const operations: unknown[] = []
  const user = userEvent.setup()
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    }
  )
  mockIPC((command, input) => {
    const { scope, request } = input as { scope?: string; request?: { action: string } }
    if (command === 'local_backup') {
      if (request?.action === 'points') return [{ id: 'retained', time: 1728633600000, size: 100 }]
      operations.push(request)
      return null
    }
    if (command === 'read_records') {
      if (scope === 'preferences') return { 'app.language': 'zh-CN' }
      if (scope === 'providers') return { models: {}, order: [], providers: { openai: { id: 'openai', apiKeys: [] } } }
      return {}
    }
    if (command === 'get_settings')
      return {
        defaultModel: 'example',
        proxy: null,
        models: [{ id: 'example', model: 'example', protocol: 'responses', endpoint: 'https://api.openai.com/v1' }]
      }
    if (command === 'library_index') return { topicId: 'math' }
    if (command === 'patch_records' || command === 'apply_window_appearance') return
    throw new Error(command)
  })
  const runtime = createBridge()
  installPreferences(runtime.bridge)
  install(runtime.bridge)
  await runtime.start()
  const { preferenceService } = await import('@data/PreferenceService')
  await preferenceService.preloadAll()
  const { initI18n } = await import('@renderer/i18n/resolver')
  await initI18n()
  const { PopupHost } = await import('@renderer/components/PopupHost')
  const { default: LocalBackupSettings } = await import('@renderer/pages/settings/DataSettings/LocalBackupSettings')
  render(
    <>
      <textarea defaultValue="待发草稿" />
      <LocalBackupSettings />
      <PopupHost />
    </>
  )
  await screen.findByText(/恢复前的资料/)
  await user.click(screen.getByRole('switch'))
  await user.click(screen.getByRole('button', { name: '本地备份' }))
  const save = await screen.findByRole('dialog', { name: '数据备份' })
  expect(save.textContent).toContain('精简备份')
  expect(save.textContent).toContain('未加密')
  expect(operations).toEqual([])
  await user.click(within(save).getByRole('button', { name: '选择备份位置' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(operations).toEqual([{ action: 'export', skipFiles: true }])
  await user.click(screen.getByRole('button', { name: '恢复' }))
  const restore = await screen.findByRole('dialog', { name: '数据恢复' })
  await user.click(within(restore).getByRole('button', { name: '取消' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(operations).toHaveLength(1)
  await user.click(screen.getByRole('button', { name: '恢复' }))
  await user.click(await screen.findByRole('button', { name: '选择备份文件' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(operations.at(-1)).toEqual({ action: 'restore' })
  await user.click(screen.getByRole('button', { name: /^恢复 2024/ }))
  await waitFor(() => expect(operations.at(-1)).toEqual({ action: 'recover', id: 'retained' }))
  expect(screen.getByRole<HTMLTextAreaElement>('textbox').value).toBe('待发草稿')
})
