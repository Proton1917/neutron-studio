// @vitest-environment jsdom
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createElement } from 'react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

import type { DataRequest } from '@shared/data/api/types'
import type { Painting } from '@shared/data/types/painting'

import { install as installFiles } from '../files'
import { otherArchives } from '../library/archives'
import { install as installPreferences } from '../preferences'
import { createBridge } from '../runtime'
import { install } from './index'
import { paintingTemplates } from './templates'

const records = vi.hoisted(() => new Map<string, Painting>())
const image = vi.hoisted(() => vi.fn())
const decide = vi.hoisted(() => vi.fn())
vi.mock('@tauri-apps/api/core', () => ({
  Channel: class {
    constructor(readonly onmessage: (event: unknown) => void) {}
  },
  async invoke(command: string, args: any) {
    if (command === 'read_records') {
      if (args.key) return records.has(args.key) ? { ...records.get(args.key) } : null
      return Object.fromEntries([...records].map(([key, row]) => [key, { ...row }]))
    }
    if (command === 'patch_records') {
      for (const [key, row] of Object.entries<Painting>(args.updates)) records.set(key, { ...row })
      for (const key of args.deletions) records.delete(key)
      return
    }
    if (command === 'painting_generate') return image(args)
    if (command === 'painting_download_decision') return decide(args)
    throw new Error(command)
  }
}))
vi.mock('../providers', () => ({
  getModel: async () => ({ providerId: 'custom', isEnabled: true, outputModalities: ['image'] }),
  getModelConfig: async () => ({ id: 'saved-model' }),
  getProvider: async () => ({ isEnabled: true })
}))

function open() {
  const { bridge } = createBridge()
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  installPreferences(bridge)
  installFiles(bridge)
  install(bridge)
}
beforeEach(() => {
  image.mockReset()
  decide.mockReset()
  records.clear()
  open()
})
afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

async function data(method: DataRequest['method'], path: string, body?: unknown, params?: Record<string, unknown>) {
  const result = await window.api.dataApi.request({ id: crypto.randomUUID(), method, path, body, params })
  if (result.error) throw new Error(result.error.message)
  return result.data as any
}

const draft = { providerId: 'custom', modelId: 'draw', prompt: '春日', files: { input: [], output: [] } }

it.each([true, false])('returns an explicit decision for the requested image source (%s)', async (allow) => {
  const requestId = crypto.randomUUID()
  const ticket = crypto.randomUUID()
  const source = 'https://images.example'
  const { PopupHost } = await import('@renderer/components/PopupHost')
  render(createElement(PopupHost))
  const user = userEvent.setup()
  image.mockImplementationOnce(
    ({ events }) =>
      new Promise((resolve) => {
        decide.mockImplementationOnce(() => resolve([]))
        events.onmessage({ kind: 'confirm', ticket, origin: source, provider: false, authenticated: false })
      })
  )
  const pending = window.api.ipcApi.request('ai.image.generate', {
    requestId,
    payload: {
      uniqueModelId: 'custom::draw',
      prompt: '春日',
      paramValues: {},
      cleanupPolicy: 'delete_when_unreferenced'
    }
  })
  const dialog = await screen.findByRole('dialog')
  expect(dialog.textContent).toContain(source)
  expect(dialog.textContent).toContain('不发送供应商密钥')
  expect(decide).not.toHaveBeenCalled()
  await user.click(screen.getByRole('button', { name: allow ? '下载图片' : '不下载' }))
  await pending
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(decide).toHaveBeenCalledExactlyOnceWith({ requestId, ticket, allow })
  expect(image).toHaveBeenCalledTimes(1)
})

it('bundles local template prompts and previews without a filesystem or model request', () => {
  const templates = paintingTemplates()
  expect(templates.some((row) => row.id === 'birthday-poster')).toBe(true)
  for (const row of templates) {
    expect(row.imageUrl).toMatch(/\.webp|^data:image\/webp/)
    expect(row.prompt.length).toBeGreaterThan(0)
    expect(row.label.length).toBeGreaterThan(0)
  }
  expect(paintingTemplates()).toBe(templates)
  expect(image).not.toHaveBeenCalled()
})

it('persists the history shape, ordering and reversible trash across a new bridge', async () => {
  const first = await data('POST', '/paintings', draft)
  const second = await data('POST', '/paintings', { ...draft, providerId: 'another' })
  expect(first.modelId).toEqual('custom::draw')
  const top = await data('GET', '/paintings', undefined, { limit: 1 })
  expect(top.items[0].id).toEqual(second.id)
  expect((await data('GET', '/paintings', undefined, { cursor: top.nextCursor })).items[0].id).toBe(first.id)
  await data('PATCH', '/paintings/order:batch', { moves: [{ id: first.id, anchor: { before: second.id } }] })
  expect((await data('GET', '/paintings')).items[0].id).toBe(first.id)
  await data('PATCH', '/paintings/' + first.id, { prompt: '夏夜' })
  await expect(data('DELETE', '/paintings/' + first.id, undefined, { permanent: true })).rejects.toThrow('回收站')
  await data('DELETE', '/paintings/' + first.id)
  open()
  expect((await data('GET', '/paintings', undefined, { providerId: 'custom' })).total).toBe(0)
  expect(await otherArchives('paintings')).toMatchObject([{ name: '夏夜', entityId: first.id }])
  const third = await data('POST', '/paintings', draft)
  const restored = await data('POST', '/paintings/' + first.id + '/restore')
  expect(third.orderKey < restored.orderKey).toBe(true)
  expect((await data('GET', '/paintings/' + first.id)).prompt).toEqual('夏夜')
  await data('DELETE', '/paintings/' + first.id)
  await data('DELETE', '/paintings/' + first.id, undefined, { permanent: true })
  expect(records.has(first.id)).toBe(false)
  expect(image).not.toHaveBeenCalled()
})

it('turns the native file ID into a controlled preview and persists only file references', async () => {
  const id = crypto.randomUUID()
  const requestId = crypto.randomUUID()
  image.mockResolvedValue([{ id, name: '图片.png', mime: 'image/png', size: 321, createdAt: 5, updatedAt: 5 }])
  const row = await data('POST', '/paintings', draft)
  expect(image).not.toHaveBeenCalled()
  const result = await window.api.ipcApi.request('ai.image.generate', {
    requestId,
    payload: {
      uniqueModelId: 'custom::draw',
      prompt: '春日',
      mode: 'generate',
      paramValues: { size: '1024x1024' },
      cleanupPolicy: 'delete_when_unreferenced'
    }
  })
  expect(result).toMatchObject({ ok: true, data: { files: [{ id, origin: 'internal', ext: 'png' }] } })
  expect(image.mock.calls[0][0]).toMatchObject({ requestId, input: { modelId: 'saved-model' } })
  const path = await window.api.file.getPhysicalPath({ id })
  const { getPaintingFileUrl } = await import('@renderer/pages/paintings/utils/paintingFileUrl')
  expect(getPaintingFileUrl({ path, ext: '.png' })).toBe('rsfile://localhost/' + id + '/item')
  await data('PATCH', '/paintings/' + row.id, { files: { input: [], output: [id] } })
  expect(records.get(row.id)?.files).toEqual({ input: [], output: [id] })
})
