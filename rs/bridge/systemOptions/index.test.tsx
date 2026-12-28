// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import i18n from 'i18next'
import { initReactI18next } from 'react-i18next'
import { SWRConfig } from 'swr'
import { afterAll, afterEach, beforeAll, expect, test, vi } from 'vitest'

import translation from '@renderer/i18n/locales/zh-cn.json'
import { systemOptions } from '@renderer/pages/settings/systemOptions'

import { createBridge } from '../runtime'
import { install, resolveExecutable } from './index'

beforeAll(async () => {
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    }
  )
  const runtime = createBridge()
  install(runtime.bridge)
  await runtime.start()
  await i18n.use(initReactI18next).init({
    lng: 'zh-CN',
    resources: { 'zh-CN': { translation } },
    keySeparator: false,
    interpolation: { escapeValue: false }
  })
})

afterAll(() => vi.unstubAllGlobals())

afterEach(() => {
  cleanup()
  clearMocks()
})

test('系统要求批准时开关仍为关，用户可以取消登记', async () => {
  const { LoginItem } = await import('@renderer/pages/settings/GeneralSettings/LoginItem')
  let registered = false
  mockIPC((command, args) => {
    if (command !== 'login_item') throw new Error(command)
    const { action } = args as { action: string }
    if (action === 'enable') registered = true
    if (action === 'disable') registered = false
    return registered ? 'requiresApproval' : 'disabled'
  })
  const user = userEvent.setup()
  render(
    <SWRConfig value={{ provider: () => new Map() }}>
      <LoginItem api={systemOptions()!} />
    </SWRConfig>
  )
  const toggle = await screen.findByRole('switch', { name: '开机自动启动' })
  await waitFor(() => expect(toggle.matches(':disabled')).toBe(false))
  await user.click(toggle)
  expect(await screen.findByText(/仍需在 macOS/)).toBeTruthy()
  expect(toggle.getAttribute('aria-checked')).toBe('false')
  await user.click(screen.getByRole('button', { name: '取消登记' }))
  await waitFor(() => expect(screen.queryByText(/仍需在 macOS/)).toBeNull())
  expect(toggle.matches(':disabled')).toBe(false)
})

test('环境依赖只检查本机，添加后命令可解析，确认解除关联后保留系统程序', async () => {
  const { default: EnvironmentDependencies } =
    await import('@renderer/pages/settings/DependenciesSettings/EnvironmentDependencies')
  const system = { name: 'uv', path: '/opt/homebrew/bin/uv', custom: false, available: true }
  const local = { ...system, path: '/example/bin/uv', custom: true }
  let linked = false
  const operations: string[] = []
  mockIPC((command, args) => {
    if (command !== 'external_tools') throw new Error(command)
    const { action } = args as { action: { kind: string; name?: string } }
    operations.push(action.kind)
    if (action.kind === 'inspect') return [linked ? local : system]
    if (action.kind === 'add') linked = true
    if (action.kind === 'remove' && action.name === 'uv') linked = false
    return linked ? [local] : []
  })
  const user = userEvent.setup()
  render(
    <SWRConfig value={{ provider: () => new Map() }}>
      <EnvironmentDependencies />
    </SWRConfig>
  )
  expect(await screen.findByText(system.path)).toBeTruthy()
  expect(new Set(operations)).toEqual(new Set(['inspect']))
  await user.click(screen.getByRole('button', { name: '添加工具' }))
  expect(await screen.findByText(local.path)).toBeTruthy()
  expect(await resolveExecutable('uv')).toBe(local.path)
  expect(await resolveExecutable(system.path)).toBeUndefined()
  await user.click(screen.getByRole('button', { name: '移除关联' }))
  const confirm = within(await screen.findByRole('dialog', { name: '移除关联' }))
  await user.click(confirm.getByRole('button', { name: '移除关联' }))
  expect(await screen.findByText(system.path)).toBeTruthy()
  expect(await resolveExecutable('uv')).toBeUndefined()
})
