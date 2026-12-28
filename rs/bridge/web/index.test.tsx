// @vitest-environment jsdom
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import i18n from 'i18next'
import { afterEach, expect, it, vi } from 'vitest'

import { install as preferences } from '../preferences'
import { createBridge } from '../runtime'
import { clientRoutes, install } from './index'

const records = vi.hoisted(() => new Map<string, unknown>())
vi.mock('@tauri-apps/api/core', () => ({
  async invoke(command: string, input: { scope: string; key: string; updates: Record<string, unknown> }) {
    if (command === 'read_records') {
      const value = records.get(input.scope + '/' + input.key)
      return value && typeof value === 'object' ? { ...value } : (value ?? null)
    }
    if (command === 'patch_records') {
      for (const [key, value] of Object.entries(input.updates)) records.set(input.scope + '/' + key, value)
      return
    }
    throw new Error(command)
  }
}))

afterEach(() => {
  cleanup()
  window.dispatchEvent(new Event('pagehide'))
  vi.unstubAllGlobals()
  records.clear()
})

it('在原版设置中单独授权搜索、抓取和备用服务，撤销后不再传入模型', async () => {
  vi.stubGlobal('__TAURI_INTERNALS__', {})
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  const { bridge } = createBridge()
  preferences(bridge)
  install(bridge)
  await i18n.init({ lng: 'zh-CN', resources: { 'zh-CN': { translation: {} } } })
  const { ClientWebSettings } = await import('@renderer/pages/settings/WebSearchSettings/components/ClientWebSettings')
  const user = userEvent.setup()
  const view = render(<ClientWebSettings />)
  const search = () => screen.getByRole('switch', { name: /ExaMCP/ })
  const fetch = () => screen.getByRole('switch', { name: /Jina/ })
  expect((await clientRoutes()).search).toBeUndefined()
  await user.click(search())
  await waitFor(() => expect(search().getAttribute('aria-checked')).toBe('true'))
  const first = await clientRoutes()
  expect(first.search).toBeTruthy()
  expect(first.fetch).toBeUndefined()
  await user.click(fetch())
  await waitFor(() => expect(fetch().getAttribute('aria-checked')).toBe('true'))
  expect(records.get('web/routes')).toMatchObject({ fetchUrls: { id: 'jina', host: 'https://r.jina.ai' } })
  expect(records.get('web/routes')).not.toHaveProperty('fetchUrls.fallback')
  await user.click(screen.getByRole('switch', { name: /直接读取网页|Direct fetch/ }))
  await waitFor(() => expect(records.get('web/routes')).toHaveProperty('fetchUrls.fallback.id', 'fetch'))
  view.unmount()
  render(<ClientWebSettings />)
  await waitFor(() => expect(search().getAttribute('aria-checked')).toBe('true'))
  await user.click(search())
  await waitFor(() => expect(search().getAttribute('aria-checked')).toBe('false'))
  const current = await clientRoutes()
  expect(current.search).toBeUndefined()
  expect(current.fetch).toBeTruthy()
})
