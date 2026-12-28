// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, test, vi } from 'vitest'

import { install as installBackup } from '../backup'
import { install as installPreferences } from '../preferences'
import { createBridge } from '../runtime'
import { install } from './index'

afterEach(() => {
  cleanup()
  window.dispatchEvent(new Event('pagehide'))
  clearMocks()
  vi.unstubAllGlobals()
})

test('云端只收到用户确认的目标和范围，取消、无效文件名或换服务器时不传输凭据', async () => {
  const operations: unknown[] = []
  const writes: unknown[] = []
  const endpoint = 'https://cloud.example.test/dav'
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
    if (command === 'cloud_backup') {
      operations.push(input)
      return [{ fileName: 'saved.nsrs', modifiedTime: '2026-12-11T08:00:00Z', size: 2048 }]
    }
    if (command === 'patch_records') {
      writes.push(input)
      return
    }
    if (command === 'read_records') {
      const { scope } = input as { scope: string }
      if (scope === 'preferences')
        return {
          'app.language': 'zh-CN',
          'data.backup.webdav.host': endpoint,
          'data.backup.webdav.path': '/family',
          'data.backup.s3.endpoint': 'https://objects.example.test',
          'data.backup.s3.bucket': 'archive',
          'data.backup.s3.region': 'us-east-1'
        }
      if (scope === 'providers') return { models: {}, order: [], providers: { openai: { id: 'openai', apiKeys: [] } } }
      return {}
    }
    if (command === 'get_settings')
      return {
        defaultModel: 'example',
        proxy: null,
        models: [{ id: 'example', model: 'example', protocol: 'responses', endpoint: 'https://api.example.test/v1' }]
      }
    if (command === 'library_index') return { topicId: 'math' }
    if (command === 'apply_window_appearance') return
    throw new Error(command)
  })
  const runtime = createBridge()
  installPreferences(runtime.bridge)
  installBackup(runtime.bridge)
  install(runtime.bridge)
  await runtime.start()
  const { preferenceService } = await import('@data/PreferenceService')
  await preferenceService.preloadAll()
  const { initI18n } = await import('@renderer/i18n/resolver')
  await initI18n()
  const { PopupHost } = await import('@renderer/components/PopupHost')
  const { default: CloudBackupSettings } = await import('@renderer/pages/settings/DataSettings/CloudBackupSettings')
  const controls = (service: 's3' | 'webdav' | 'nutstore') => (
    <>
      <CloudBackupSettings key={service} service={service} />
      <PopupHost />
    </>
  )
  const { rerender } = render(controls('webdav'))
  const upload = screen.getByRole<HTMLButtonElement>('button', { name: '备份到 WebDAV' })
  expect(upload.disabled).toBe(true)
  await user.type(screen.getByLabelText('WebDAV 用户名'), 'sample')
  await user.type(screen.getByLabelText('WebDAV 密码'), 'session-only')
  await user.click(screen.getByRole('switch'))
  await user.click(upload)
  const dialog = await screen.findByRole('dialog')
  expect(dialog.textContent).toContain(endpoint + '/family')
  expect(dialog.textContent).toContain('精简备份')
  expect(dialog.textContent).toContain('未加密')
  await user.click(within(dialog).getByRole('button', { name: '取消' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  await user.click(upload)
  const modal = await screen.findByRole('dialog')
  const name = within(modal).getByRole<HTMLInputElement>('textbox')
  expect(name.value).toMatch(/\.nsrs$/)
  await user.clear(name)
  await user.type(name, '../invalid.nsrs')
  await user.click(within(modal).getByRole('button', { name: '确认' }))
  expect(operations).toEqual([])
  await user.clear(name)
  await user.type(name, 'notes.nsrs')
  await user.click(within(modal).getByRole('button', { name: '确认' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(operations).toEqual([
    {
      destination: { endpoint, user: 'sample', secret: 'session-only', path: '/family' },
      action: { kind: 'upload', fileName: 'notes.nsrs', skipFiles: true }
    }
  ])
  await user.clear(screen.getByLabelText('WebDAV 地址'))
  await user.type(screen.getByLabelText('WebDAV 地址'), 'https://demo:pw@invalid.example.test')
  await user.tab()
  expect(screen.getByLabelText<HTMLInputElement>('WebDAV 密码').value).toBe('')
  expect(upload.disabled).toBe(true)
  rerender(controls('nutstore'))
  expect(screen.getByLabelText<HTMLInputElement>('WebDAV 地址').readOnly).toBe(true)
  expect(screen.getByLabelText<HTMLInputElement>('WebDAV 密码').value).toBe('')
  rerender(controls('s3'))
  await user.type(screen.getByLabelText('Access Key ID'), 'sample-id')
  await user.type(screen.getByLabelText('Secret Access Key'), 'session-only')
  await user.click(screen.getByRole('button', { name: '管理备份' }))
  await user.click(await screen.findByRole('button', { name: '取消' }))
  expect(operations).toHaveLength(1)
  await user.click(screen.getByRole('button', { name: '管理备份' }))
  await user.click(await screen.findByRole('button', { name: '确认' }))
  await screen.findByText('saved.nsrs')
  expect(operations[1]).toEqual({
    destination: {
      endpoint: 'https://objects.example.test',
      path: '',
      user: 'sample-id',
      secret: 'session-only',
      s3: { region: 'us-east-1', bucket: 'archive' }
    },
    action: { kind: 'list' }
  })
  await user.click(screen.getByRole('button', { name: '恢复' }))
  await screen.findByText(/请选择可信的/)
  await user.click(await screen.findByRole('button', { name: '取消' }))
  expect(operations).toHaveLength(2)
  expect(JSON.stringify(writes)).not.toMatch(/session-only|sample-id|invalid.example.test/)
})
