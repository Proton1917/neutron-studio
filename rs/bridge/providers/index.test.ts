// @vitest-environment jsdom
import { beforeEach, expect, test, vi } from 'vitest'

import type { DataRequest, DataResponse } from '@shared/data/api/types'
import { ModelSchema } from '@shared/data/types/model'
import { ProviderSchema } from '@shared/data/types/provider'
import { resolveOpenAIProMode } from '@shared/utils/openAIProMode'

import type { ModelConfig } from '../../src/types'
import { resolveModels } from '../model'
import * as preferences from '../preferences'
import { copyForIpc } from '../preferences/cache'
import { createBridge } from '../runtime'
import {
  getDefaultModelId,
  getModel,
  getModelConfig,
  getProvider,
  getProviderConfig,
  install,
  listModels,
  listProviders,
  setDefaultModelId,
  setProxy
} from './index'

const backend = vi.hoisted(() => ({
  settings: { defaultModel: 'router-flash', models: [] as ModelConfig[], proxy: null as string | null },
  records: null as unknown,
  headers: new Map<string, Record<string, string>>(),
  entries: new Map<string, unknown[]>(),
  writes: [] as unknown[]
}))

vi.mock('@tauri-apps/api/core', () => ({
  async invoke(name: string, args: any) {
    if (name === 'get_settings') return copyForIpc(backend.settings)
    if (name === 'read_records') return copyForIpc(backend.records)
    if (name === 'has_api_key') return false
    if (name === 'save_settings') {
      backend.writes.push(args)
      backend.settings = copyForIpc(args.settings)
      return copyForIpc(backend.settings)
    }
    if (name === 'patch_records') {
      backend.writes.push(args)
      backend.records = copyForIpc(args.updates.metadata)
      return
    }
    if (name === 'update_provider_headers' || name === 'provider_headers') {
      const target = [args.model.id.split('/')[1], args.model.protocol, args.model.endpoint].join('/')
      const current = backend.headers.get(target) ?? {}
      if (name === 'provider_headers') return copyForIpc(current)
      for (const [key, value] of Object.entries(args.patch as Record<string, string | null>)) {
        if (value === null) delete current[key]
        else current[key] = value
      }
      backend.headers.set(target, current)
      return
    }
    if (name === 'update_provider_keys' || name === 'provider_keys') {
      const target = [args.model.id.split('/')[1], args.model.protocol, args.model.endpoint].join('/')
      if (args.keys)
        backend.entries.set(
          target,
          args.keys.map((k: any) => ({
            id: k.id,
            isEnabled: k.isEnabled,
            label: k.label,
            key: 'RS-KEYCHAIN-' + k.id,
            keychainOnly: true
          }))
        )
      return copyForIpc(backend.entries.get(target) ?? [])
    }
    throw new Error(name)
  }
}))

async function open() {
  const runtime = createBridge()
  install(runtime.bridge)
  await runtime.start()
}

function request(method: DataRequest['method'], path: string, body?: unknown, params?: DataRequest['params']) {
  const api = (window as unknown as { api: { dataApi: { request: (req: DataRequest) => Promise<DataResponse> } } }).api
  return api.dataApi.request({ id: 'request', method, path, body, params })
}

const flash = 'deepseek/deepseek-v4.1-flash-1214'
const uid = 'openrouter::' + flash
const router = 'https://openrouter.ai/api/v1'
const endpoint = 'openai-chat-completions'
const base: ModelConfig = {
  id: 'router-flash',
  name: 'DeepSeek Flash 1214 · OpenRouter',
  model: flash,
  protocol: 'openRouter',
  endpoint: router,
  tools: true,
  vision: true,
  pdf: false,
  contextWindow: 1048576,
  maxTokens: null,
  provider: null,
  temperature: null,
  effort: null,
  retries: 0,
  maxToolRounds: 100
}
beforeEach(async () => {
  backend.records = null
  backend.entries.clear()
  backend.headers.clear()
  backend.writes = []
  backend.settings = {
    defaultModel: base.id,
    models: [
      base,
      { ...base, id: 'router-astra', model: 'openai/gpt-6.3-astra', name: 'Astra', pdf: true },
      {
        ...base,
        id: 'astra',
        protocol: 'responses',
        model: 'gpt-6.3-astra',
        endpoint: 'https://api.openai.com/v1',
        pdf: true
      }
    ],
    proxy: null
  }
  await open()
})

test('协作摘要优先使用指定的快速模型，失效时不把内容转交给其他模型', async ({ onTestFinished }) => {
  const quick = {
    ...base,
    id: 'fast',
    model: 'deepseek-flash',
    name: 'Quick',
    protocol: 'deepSeek' as const,
    endpoint: 'https://api.deepseek.com',
    maxTokens: 128
  }
  backend.settings.models.push(quick)
  backend.records = { providers: {}, models: { [uid]: { proModeHarness: true } }, order: [] }
  await open()
  const choice = { uniqueModelId: uid, proModeModelId: uid }
  let selected: string | null = 'deepseek::deepseek-flash'
  const original = preferences.getPreference
  const preference = vi
    .spyOn(preferences, 'getPreference')
    .mockImplementation((key) => (key === 'feature.quick_assistant.model_id' ? selected : original(key)))
  onTestFinished(() => preference.mockRestore())
  const result = await resolveModels(choice)
  expect(result.models).toMatchObject([{ id: base.id, effort: 'max' }])
  expect(result.proSummaryModel).toMatchObject({ id: 'fast', endpoint: quick.endpoint, maxTokens: 128, retries: 0 })
  selected = 'deepseek::removed'
  expect((await resolveModels(choice)).proSummaryModel).toBeNull()
  selected = null
  expect((await resolveModels(choice)).proSummaryModel?.id).toBe(base.id)
  expect((await resolveModels({ uniqueModelId: uid })).proSummaryModel).toBeUndefined()
  expect(
    (await resolveModels({ ...choice, mentionedModelIds: [uid, 'deepseek::deepseek-flash'] })).proSummaryModel
  ).toBeUndefined()
})

test('原有自定义配置与官方模型同名时按原 ID 取回端点，不补写此前未使用的版本路径', async () => {
  const alias = { ...base, id: crypto.randomUUID(), endpoint: 'https://custom.invalid/compat' }
  backend.settings.models.push(alias)
  backend.settings.defaultModel = alias.id
  await open()
  const raw = await getDefaultModelId()
  expect(raw).not.toBe(uid)
  expect((await getModelConfig(raw)).endpoint).toBe(alias.endpoint)
  expect((await getProviderConfig((await getModel(raw)).providerId)).id).toBe(alias.id)
  expect((await getModelConfig(uid)).endpoint).toBe(router)
})

test('原版模型和供应商可直接用于两条 Astra Pro 路径，斜杠 ID 和用户限额重开后保留', async () => {
  for (const p of await listProviders()) ProviderSchema.parse(p)
  for (const m of await listModels()) ModelSchema.parse(m)
  expect(await getDefaultModelId()).toBe(uid)
  expect((await request('GET', '/models/' + encodeURIComponent(uid))).data).toMatchObject({
    id: uid,
    apiModelId: flash
  })
  for (const id of ['openrouter::openai/gpt-6.3-astra', 'openai::gpt-6.3-astra']) {
    const model = await getModel(id)
    const provider = await getProvider(model.providerId)
    expect(model.capabilities).not.toContain('audio-recognition')
    expect(model.inputModalities).not.toContain('audio')
    expect(resolveOpenAIProMode(provider, model)).toEqual({ kind: 'request', transport: 'persistent' })
  }
  expect(
    (await request('PATCH', '/models/' + uid, { maxOutputTokens: 180000, reasoning: { defaultEffort: 'high' } })).status
  ).toBe(200)
  await Promise.all([setDefaultModelId('openai::gpt-6.3-astra'), setProxy('')])
  await open()
  expect(await getModelConfig(uid)).toMatchObject({ id: 'router-flash', maxTokens: 180000, effort: 'high' })
  expect(await getModel(uid)).toMatchObject({ maxOutputTokens: 180000, hasCustomMaxOutputTokens: true })
  expect(backend.settings).toMatchObject({ proxy: '', defaultModel: 'astra' })
  await request('PATCH', '/models/' + uid, { maxOutputTokens: null })
  await open()
  expect((await getModelConfig(uid)).maxTokens).toBeNull()
  expect(ModelSchema.parse(await getModel(uid))).toMatchObject({
    maxOutputTokens: 393216,
    hasCustomMaxOutputTokens: false
  })
})

test('同地址独立服务商先设密钥再加模型，重开后可分别编辑。换地址及改回均不带旧密钥', async () => {
  const address = 'https://service.invalid/v1'
  for (const id of ['one', 'two']) {
    const result = await request('POST', '/providers', {
      providerId: id,
      name: id,
      endpointConfigs: { [endpoint]: { baseUrl: address } },
      defaultChatEndpoint: endpoint,
      apiKeys: [{ id: 'first', key: 'test-credential-' + id, isEnabled: true }]
    })
    expect(result.status).toBe(201)
    expect(JSON.stringify(result)).not.toContain('test-credential')
    expect(
      (await request('POST', '/models', [{ providerId: id, modelId: 'a/b', capabilities: ['function-call'] }])).status
    ).toBe(201)
  }
  expect(backend.entries.size).toBe(2)
  await open()
  const first = await getModelConfig('one::a/b')
  expect(first.id).not.toBe((await getModelConfig('two::a/b')).id)
  const url = '/providers/one/api-keys'
  expect((await request('GET', url)).data).toMatchObject({ keys: [{ id: 'first', keychainOnly: true }] })
  await request('PATCH', url + '/first', { key: 'test-credential-edited', isEnabled: false })
  expect((await request('GET', url, undefined, { enabled: true })).data).toEqual({ keys: [] })
  for (const baseUrl of ['https://different.invalid/v1', address]) {
    expect((await request('PATCH', '/providers/one', { endpointConfigs: { [endpoint]: { baseUrl } } })).status).toBe(
      200
    )
    await open()
    expect((await request('GET', url)).data).toEqual({ keys: [] })
    expect((await getModelConfig('one::a/b')).id).not.toBe(first.id)
    expect((await getModelConfig('one::a/b')).endpoint).toBe(baseUrl)
  }
  expect((await request('GET', '/providers/two/api-keys')).data).toMatchObject({
    keys: [{ id: 'first', isEnabled: true }]
  })
  expect(JSON.stringify(backend.writes)).not.toContain('test-credential')
})

test('批量更新中途失败不提交，拒绝明文凭据、跨供应商同步删除及删除当前默认模型', async () => {
  const bad = await request('PATCH', '/models', [
    { uniqueModelId: uid, patch: { name: '错误' } },
    { uniqueModelId: 'openrouter::missing', patch: { name: '无效' } }
  ])
  expect(bad.status).toBe(400)
  expect((await getModel(uid)).name).toBe(base.name)
  for (const patch of [
    { endpointConfigs: { [endpoint]: { baseUrl: 'https://host.invalid/?token=private-input' } } },
    { providerSettings: { extraHeaders: { Authorization: ['private-input'] } } }
  ]) {
    const failure = await request('PATCH', '/providers/openrouter', patch)
    expect(failure.status).toBe(400)
    expect(JSON.stringify(failure)).not.toContain('private-input')
  }
  expect((await request('DELETE', '/models/' + uid)).status).toBe(400)
  expect((await request('POST', '/providers/openai/models:reconcile', { toAdd: [], toRemove: [uid] })).status).toBe(400)
  expect(backend.writes).toEqual([])
})

test('清理失效模型时保留三类默认模型和自定义项，重开后只移除其余失效预设', async ({ onTestFinished }) => {
  const defaults = new Map([
    ['feature.quick_assistant.model_id', 'openai::claude-sonnet-5-5'],
    ['feature.translate.model_id', 'openai::gpt-4o-mini']
  ])
  const preference = vi.spyOn(preferences, 'getPreference').mockImplementation((key) => defaults.get(key) ?? null)
  onTestFinished(() => preference.mockRestore())
  const added = ['claude-sonnet-5-5', 'gpt-4o-mini', 'deepseek-v4-flash', 'my-vendor/custom']
  const result = await request(
    'POST',
    '/models',
    added.map((modelId) => ({ providerId: 'openai', modelId }))
  )
  expect(result.status).toBe(201)
  const chat = 'openai::gpt-6.3-astra'
  await setDefaultModelId(chat)
  const saved = [chat, ...defaults.values(), 'openai::my-vendor/custom']
  const cleaned = await request('POST', '/providers/openai/models:reconcile', {
    toAdd: [],
    toRemove: [...saved, 'openai::deepseek-v4-flash']
  })
  expect(cleaned.data).toMatchObject(saved.map((id) => ({ id })))
  await open()
  expect((await listModels()).filter((m) => m.providerId === 'openai').map((m) => m.id)).toEqual(saved)
  expect(await getDefaultModelId()).toBe(chat)
})

test('New API 重开后区分未指定和已清空端点类型，不改写实际对话地址', async () => {
  const id = 'new-api::sample'
  const url = 'https://profile.invalid/v1'
  backend.settings.models.push({ ...base, id, protocol: 'chat', endpoint: url, model: 'sample' })
  await open()
  expect((await getModel(id)).endpointTypes).toEqual([endpoint])
  for (const endpointTypes of [[endpoint, 'openai-image-edit'], []]) {
    const updated = await request('PATCH', '/models/' + id, { endpointTypes })
    expect(updated.data).toMatchObject({ endpointTypes })
    await open()
    expect((await getModel(id)).endpointTypes).toEqual(endpointTypes)
    expect(await getModelConfig(id)).toMatchObject({ protocol: 'chat', endpoint: url })
  }
})

test('指定的首选协议不可用时拒绝新建，不得将凭据绑定到其他候选地址', async () => {
  for (const primary of ['google-generate-content', 'anthropic-messages']) {
    const result = await request('POST', '/providers', {
      providerId: 'custom-' + primary,
      name: '测试',
      defaultChatEndpoint: primary,
      endpointConfigs: {
        [endpoint]: { baseUrl: 'https://other.invalid/v1' },
        'google-generate-content': { baseUrl: 'https://chosen.invalid/v1' }
      },
      apiKeys: [{ id: 'a', key: 'test-only', isEnabled: true }]
    })
    expect(result.status).toBe(400)
    expect(backend.entries.size).toBe(0)
    expect(backend.writes).toEqual([])
  }
})

test('向已有服务商添加第二个协议端点不会清空原地址密钥或改写原模型目标', async () => {
  const primary = 'https://custom.invalid/v1'
  const secondary = 'https://secondary.invalid/v1'
  const providerId = 'local-two'
  const endpointConfigs = { [endpoint]: { baseUrl: primary } }
  await request('POST', '/providers', {
    providerId,
    name: '自定义',
    endpointConfigs,
    defaultChatEndpoint: endpoint,
    apiKeys: [{ id: 'primary', key: 'example-credential', isEnabled: true }]
  })
  await request('POST', '/models', [{ providerId, modelId: 'base', endpointTypes: [endpoint] }])
  const initial = await getModelConfig('local-two::base')
  const update = await request('PATCH', '/providers/local-two', {
    endpointConfigs: { ...endpointConfigs, 'anthropic-messages': { baseUrl: secondary } },
    defaultChatEndpoint: endpoint,
    providerSettings: { extraHeaders: {} }
  })
  expect(update.status).toBe(200)
  expect(
    (await request('POST', '/models', [{ providerId, modelId: 'other', endpointTypes: ['anthropic-messages'] }])).status
  ).toBe(201)
  await open()
  expect(await getModelConfig('local-two::base')).toEqual(initial)
  expect(await getModelConfig('local-two::other')).toMatchObject({ protocol: 'anthropic', endpoint: secondary })
  expect((await request('GET', '/providers/local-two/api-keys')).data).toMatchObject({
    keys: [{ id: 'primary', isEnabled: true }]
  })
})

test('上游配置与协议同时到达 Rust 模型，切回自动后不残留上游约束', async () => {
  await request('PATCH', '/providers/openrouter', {
    providerSettings: { openRouterUpstreams: { [flash]: 'DeepSeek' } }
  })
  await request('PATCH', '/models/' + uid, { endpointTypes: ['openai-responses'] })
  await open()
  expect(await getModelConfig(uid)).toMatchObject({
    protocol: 'openRouter',
    options: { openRouterProtocol: 'openai-responses' },
    provider: { only: ['DeepSeek'], order: ['DeepSeek'], allow_fallbacks: false }
  })
  await request('PATCH', '/providers/openrouter', { providerSettings: { openRouterUpstreams: { [flash]: null } } })
  expect((await getModelConfig(uid)).provider).toBeNull()
})

test('原版预设投影、目录补全、排序和同步删除遵守 DataApi 范围', async () => {
  for (const id of ['openrouter', 'deepseek', 'openai', 'anthropic', 'grok']) {
    const preset = await request('GET', '/providers/' + id + '/preset', undefined, { fields: ['models'] })
    expect(preset.status).toBe(200)
    const value = preset.data as { models: unknown[] }
    expect(value).not.toHaveProperty('endpointConfigs')
    for (const item of value.models) ModelSchema.parse(item)
  }
  const resolved = await request('GET', '/providers/openai/models:resolve', undefined, {
    ids: ['gpt-6.3-astra', 'my-vendor/id']
  })
  expect(resolved.data).toMatchObject([
    { id: 'openai::gpt-6.3-astra', supportsFastMode: true },
    { id: 'openai::my-vendor/id' }
  ])
  await request('PATCH', '/providers/order:batch', { moves: [{ id: 'anthropic', anchor: { position: 'first' } }] })
  await request('POST', '/providers/openai/models:reconcile', {
    toAdd: [{ providerId: 'openai', modelId: 'my-vendor/id' }],
    toRemove: []
  })
  await open()
  expect((await listProviders())[0].id).toBe('anthropic')
  expect((await request('DELETE', '/models', undefined, { ids: 'openai::my-vendor/id' })).status).toBe(204)
  expect((await request('GET', '/models/openai::my-vendor/id')).status).toBeGreaterThanOrEqual(400)
})

test('兼容地址使用原版版本后缀约定，图片地址保持隔离，修改后重开不退回聊天端点', async () => {
  const created = await request('POST', '/providers', {
    providerId: 'local',
    name: '本机',
    defaultChatEndpoint: endpoint,
    endpointConfigs: {
      [endpoint]: { baseUrl: 'https://local.invalid/custom#' },
      'openai-image-generation': { baseUrl: 'https://image.invalid/api' }
    }
  })
  expect(created.status).toBe(201)
  const result = await request('POST', '/models', [
    { providerId: 'local', modelId: 'chat' },
    {
      providerId: 'local',
      modelId: 'image',
      endpointTypes: ['openai-image-generation'],
      capabilities: ['image-generation']
    }
  ])
  expect(result.status).toBe(201)
  await open()
  expect((await getModelConfig('local::chat')).endpoint).toBe('https://local.invalid/custom')
  expect((await getModelConfig('local::image')).endpoint).toBe('https://image.invalid/api/v1')
  expect((await getModel('local::image')).capabilities).toContain('image-generation')
  expect(
    (
      await request('PATCH', '/providers/local', {
        endpointConfigs: { [endpoint]: { baseUrl: 'https://host.invalid/#sensitive' } }
      })
    ).status
  ).toBe(400)
})

test('OpenRouter 首个模型改用另一个地址时，重开后密钥设置和新增模型仍分别跟随正确端点', async () => {
  const responses = 'openai-responses'
  const host = 'https://local.invalid/api'
  const patch = {
    endpointConfigs: { [endpoint]: { baseUrl: host }, [responses]: { baseUrl: host + '#' } }
  }
  expect((await request('PATCH', '/providers/openrouter', patch)).status).toBe(200)
  expect((await request('PATCH', '/models/' + uid, { endpointTypes: [responses] })).status).toBe(200)
  await open()
  expect((await getModelConfig(uid)).endpoint).toBe(host)
  expect((await getProviderConfig('openrouter')).endpoint).toBe(host + '/v1')
})

test('OpenRouter 次要端点的相同模型请求保持同一凭据范围，重开后主端点仍按原范围取用', async () => {
  const responses = 'openai-responses'
  const secondary = 'https://responses.invalid/v1'
  const providerId = 'openrouter'
  expect(
    (
      await request('PATCH', '/providers/openrouter', {
        endpointConfigs: { [endpoint]: { baseUrl: router }, [responses]: { baseUrl: secondary } }
      })
    ).status
  ).toBe(200)
  expect((await request('PATCH', '/models/' + uid, { endpointTypes: [responses] })).status).toBe(200)
  const first = await getModelConfig(uid)
  expect(first.endpoint).toBe(secondary)
  expect(
    (await request('POST', '/models', [{ providerId, modelId: 'second', endpointTypes: [responses] }])).status
  ).toBe(201)
  const other = await getModelConfig('openrouter::second')
  expect(other.endpoint).toBe(secondary)
  expect(other.id.split('/')[1]).toEqual(first.id.split('/')[1])
  await open()
  expect(
    (await request('POST', '/models', [{ providerId, modelId: 'primary', endpointTypes: [endpoint] }])).status
  ).toBe(201)
  expect(await getModelConfig('openrouter::primary')).toMatchObject({ id: 'openrouter::primary', endpoint: router })
  expect((await request('PATCH', '/models/' + uid, { endpointTypes: [endpoint] })).status).toBe(200)
  expect(await getModelConfig(uid)).toMatchObject({ id: uid, endpoint: router })
})

test('切换已配置的首选端点时分别取回密钥与请求头，更换地址时不继承', async () => {
  const alternate = 'openai-responses'
  const id = 'split'
  const path = '/providers/' + id
  const a = 'https://one.invalid/v1'
  const b = 'https://two.invalid/v1'
  const { credentials } = await import('./state')
  const first = await request('POST', '/providers', {
    providerId: id,
    name: '独立端点',
    defaultChatEndpoint: endpoint,
    endpointConfigs: { [endpoint]: { baseUrl: a }, [alternate]: { baseUrl: b } },
    apiKeys: [{ id: 'first', key: 'isolated-one', isEnabled: true }],
    providerSettings: { extraHeaders: { 'X-Route': 'isolated-a' } }
  })
  expect(first.status).toBe(201)
  expect(JSON.stringify(first)).not.toContain('isolated-')
  await request('POST', '/models', [
    { providerId: id, modelId: 'a', endpointTypes: [endpoint] },
    { providerId: id, modelId: 'b', endpointTypes: [alternate] }
  ])
  const model = await getModelConfig('split::a')
  const switchTo = (defaultChatEndpoint: string) => request('PATCH', path, { defaultChatEndpoint })
  expect((await switchTo(alternate)).status).toBe(200)
  expect(await credentials.headers(id, true)).toEqual({})
  expect((await request('GET', path + '/api-keys')).data).toEqual({ keys: [] })
  await request('PUT', path + '/api-keys', { keys: [{ id: 'second', key: 'isolated-two', isEnabled: true }] })
  await request('PATCH', path, { providerSettings: { extraHeaders: { 'X-Route': 'isolated-b' } } })
  await open()
  expect((await switchTo(endpoint)).status).toBe(200)
  expect(await getModelConfig('split::a')).toEqual(model)
  expect((await request('GET', path + '/api-keys')).data).toMatchObject({ keys: [{ id: 'first' }] })
  expect(await credentials.headers(id, true)).toEqual({ 'X-Route': 'isolated-a' })
  await switchTo(alternate)
  expect(await credentials.headers(id, true)).toEqual({ 'X-Route': 'isolated-b' })
  for (const baseUrl of ['https://changed.invalid/v1', b]) {
    await request('PATCH', path, { endpointConfigs: { [endpoint]: { baseUrl: a }, [alternate]: { baseUrl } } })
    await open()
    expect(await credentials.headers(id, true)).toEqual({})
    expect((await request('GET', path + '/api-keys')).data).toEqual({ keys: [] })
  }
  expect(JSON.stringify(backend.writes)).not.toContain('isolated-')
})
