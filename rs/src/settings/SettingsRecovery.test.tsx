// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeAll, expect, test } from 'vitest'

import { SettingsRecovery } from './SettingsRecovery'

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true
  }
  HTMLDialogElement.prototype.close = function () {
    this.open = false
  }
})

afterEach(() => {
  cleanup()
  clearMocks()
})

test('设置损坏需要确认，保留原文件失败时不重启，不向其他启动错误提供重置', async () => {
  const user = userEvent.setup()
  const click = (name: RegExp) => user.click(screen.getByRole('button', { name }))
  const actions: string[] = []
  const retry = () => actions.push('reload')
  mockIPC((cmd) => {
    actions.push(cmd)
    if (actions.length === 1) throw '无法保留原设置'
  })
  const view = render(<SettingsRecovery error="读取 RS 设置失败，请检查资料目录的访问权限" onRetry={retry} />)
  expect(screen.queryByRole('button', { name: /恢复默认设置/ })).toBeNull()
  view.rerender(<SettingsRecovery error="RS 设置文件无效。文件格式有误。原文件已保留。" onRetry={retry} />)
  await click(/恢复默认设置/)
  await click(/取消/)
  expect(actions).toEqual([])
  await click(/恢复默认设置/)
  await click(/保留原文件并恢复/)
  await screen.findByText('无法保留原设置')
  expect(actions).toEqual(['reset_invalid_settings'])
  await click(/恢复默认设置/)
  await click(/保留原文件并恢复/)
  expect(actions).toEqual(['reset_invalid_settings', 'reset_invalid_settings', 'reload'])
})
