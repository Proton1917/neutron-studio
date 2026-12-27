// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

import { ipcApi } from '@renderer/ipc'
import { translateText } from '@renderer/utils/translate/translateText'
import type { DataRequest, DataResponse } from '@shared/data/api/types'
import { createUniqueModelId } from '@shared/data/types/model'
import { TranslateHistorySchema } from '@shared/data/types/translate'

import { install as providers } from '../providers'
import { createBridge } from '../runtime'
import { abortTranslation, install } from './index'

const prefs = vi.hoisted(() => new Map<string, unknown>())
vi.mock('../preferences', () => ({ getPreference: (key: string) => prefs.get(key) }))
vi.mock('../library', () => ({
  getAssistant: () => {
    throw new Error('unexpected assistant')
  }
}))

const model = 'deepseek/deepseek-v4.1-flash-1214'
const id = createUniqueModelId('openrouter', model)
const usage = { input: 11, output: 7, reasoning: 0, cached: 2 }
const records: Record<string, string> = {}
const calls: {
  input: { requestId: string; turns: { text: string }[]; model: { id: string } }
  events: { onmessage: (event: unknown) => void }
}[] = []
const stopped: string[] = []

function open() {
  const { bridge } = createBridge()
  providers(bridge)
  install(bridge)
  bridge.rpc('ai.stream.abort', ({ topicId }) => abortTranslation(topicId))
}

beforeEach(() => {
  calls.length = stopped.length = 0
  for (const key of Object.keys(records)) delete records[key]
  prefs.set('chat.default_model_id', id)
  prefs.set('feature.translate.model_id', id)
  prefs.set('feature.translate.reasoning_effort', 'none')
  prefs.set('feature.translate.model_prompt', 'To {{target_language}}: {{text}}')
  mockIPC((cmd, args) => {
    const input = args as Record<string, any>
    if (cmd === 'get_settings')
      return {
        models: [{ id: 'flash', model, protocol: 'openRouter', endpoint: 'https://openrouter.ai/api/v1' }],
        defaultModel: 'flash',
        proxy: null
      }
    if (cmd === 'has_api_key') return false
    if (cmd === 'read_records') {
      if (input.scope === 'providers') return null
      if (input.key) return JSON.parse(records[input.key] ?? 'null')
      return Object.fromEntries(Object.entries(records).map(([key, value]) => [key, JSON.parse(value)]))
    }
    if (cmd === 'patch_records') {
      for (const key of input.deletions) delete records[key]
      for (const [key, value] of Object.entries(input.updates)) records[key] = JSON.stringify(value)
      return
    }
    if (cmd === 'utility_text') {
      calls.push(input as (typeof calls)[number])
      return
    }
    if (cmd === 'utility_abort') {
      stopped.push(input.requestId)
      calls
        .find((c) => c.input.requestId === input.requestId)
        ?.events.onmessage({ type: 'error', message: '已停止生成' })
      return
    }
    throw new Error(cmd)
  })
  open()
})

afterEach(() => clearMocks())

function request(method: DataRequest['method'], path: string, body?: unknown, params?: DataRequest['params']) {
  const data = window.api.dataApi as { request: (req: DataRequest) => Promise<DataResponse> }
  return data.request({ id: 'test', method, path, body, params })
}

it('streams translated text without re-expanding placeholders or losing the final span', async () => {
  const outputs: string[] = []
  const reply = translateText('USD $1 {{text}}', 'zh-cn', (value) => outputs.push(value))
  await vi.waitFor(() => expect(calls.length).toBe(1))
  expect(calls[0].input.turns).toEqual([{ role: 'user', text: 'To Chinese (Simplified): USD $1 {{text}}' }])
  expect(calls[0].input.model.id).toBe('flash')
  calls[0].events.onmessage({ type: 'delta', text: '甲' })
  calls[0].events.onmessage({ type: 'done', text: '甲乙', usage })
  expect(await reply).toBe('甲乙')
  expect(outputs).toEqual(['甲', '甲乙', '甲乙'])
})

it('stops a translation without cancelling a simultaneous one-shot prompt', async () => {
  const controller = new AbortController()
  const pending = translateText('hello', 'zh-cn', undefined, controller.signal)
  const pieces: string[] = []
  const off = ipcApi.on('ai.text.delta', ({ requestId, delta }) => pieces.push(requestId + delta))
  const text = ipcApi.request('ai.text.generate', {
    uniqueModelId: id,
    requestId: 'polish',
    prompt: 'abc',
    streamDeltas: true
  })
  await vi.waitFor(() => expect(calls.length).toBe(2))
  controller.abort()
  await expect(pending).rejects.toMatchObject({ name: 'AbortError' })
  expect(stopped).toEqual([expect.stringMatching(/^translate:/)])
  const { events } = calls.find((c) => c.input.requestId === 'text:polish')!
  events.onmessage({ type: 'delta', text: 'ABC' })
  events.onmessage({ type: 'done', text: 'ABC', usage })
  await expect(text).resolves.toMatchObject({ text: 'ABC', usage: { totalTokens: 18 } })
  expect(pieces).toEqual(['polishABC'])
  off()
})

it('aborts during model resolution and refuses translation without a selection before native execution', async () => {
  const text = ipcApi.request('ai.text.generate', { requestId: 'abort', uniqueModelId: id, prompt: 'cancel' })
  await ipcApi.request('ai.text.abort', { requestId: 'abort' })
  await expect(text).rejects.toThrow('已停止生成')
  prefs.set('feature.translate.model_id', null)
  await expect(translateText('abc', 'zh-cn')).rejects.toThrow('translate.error.not_configured')
  expect(calls).toHaveLength(0)
})

it('shares a single starter call per assistant and identity and validates the four questions', async () => {
  const input = { ownerId: 'a', mode: 'assistant' as const, identityHash: 'id', system: 'sys', prompt: 'topic' }
  const result = Promise.all([
    ipcApi.request('ai.profile_starters.generate', input),
    ipcApi.request('ai.profile_starters.generate', input)
  ])
  await vi.waitFor(() => expect(calls.length).toBe(1))
  const items = ['a', 'b', 'c', 'd'].map((title) => ({ title, hint: '', prompt: title + '?' }))
  calls[0].events.onmessage({ type: 'done', text: JSON.stringify({ items }), usage })
  const [a, b] = await result
  expect(a).toHaveLength(4)
  expect(a).toEqual(b)
})

it('preserves stars across concurrent language backfill, page boundaries, deletion and reopening', async () => {
  const langs = '/translate/languages',
    history = '/translate/histories'
  const targetLanguage = 'eo'
  const language = { langCode: targetLanguage, value: 'Esperanto', emoji: '🌍' }
  expect((await request('POST', langs, language)).status).toBe(201)
  const ids: string[] = []
  for (const sourceText of ['test 1', 'test 2', 'term 3']) {
    const created = await request('POST', history, {
      sourceText,
      targetText: '100%_literal',
      sourceLanguage: null,
      targetLanguage
    })
    ids.push(TranslateHistorySchema.parse(created.data).id)
  }
  const item = history + '/' + ids[0]
  await Promise.all([request('PATCH', item, { star: true }), request('PATCH', item, { sourceLanguage: 'en-us' })])
  open()
  expect((await request('GET', item)).data).toMatchObject({ star: true, sourceLanguage: 'en-us' })
  expect((await request('GET', history, undefined, { star: true })).data).toMatchObject({ total: 1 })
  const first = (await request('GET', history, undefined, { search: '%_', limit: 2 })).data as {
    items: { id: string }[]
    nextCursor: string
    total: number
  }
  expect(first.total).toBe(3)
  const second = (await request('GET', history, undefined, { search: '%_', cursor: first.nextCursor, limit: 2 }))
    .data as typeof first
  expect([...first.items, ...second.items].map((row) => row.id).sort()).toEqual(ids.sort())
  expect((await request('DELETE', langs + '/eo')).status).toBe(204)
  expect((await request('GET', item)).data).toMatchObject({ targetLanguage: null, star: true })
  expect((await request('DELETE', history)).status).toBe(204)
  expect((await request('GET', history)).data).toMatchObject({ total: 0 })
  expect((await request('GET', langs + '/en-us')).status).toBe(200)
  expect(calls).toHaveLength(0)
})
