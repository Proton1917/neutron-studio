import { describe, expect, it } from 'vitest'

import { DEFAULT_ASSISTANT_SETTINGS } from '@shared/data/types/assistant'
import { ENDPOINT_TYPE, ModelSchema, type Model } from '@shared/data/types/model'

import type { ModelConfig, Protocol } from '../../src/types'
import { projectModel, providerView } from '../providers/catalog'
import { catalogModels, commonUpstreams, protocols } from './catalog'
import { configure } from './selection'

function pair(providerId: string, protocol: Protocol, name: string) {
  const config: ModelConfig = {
    id: 'rs-provider/target/' + providerId + '::' + name,
    protocol,
    model: name,
    name,
    endpoint: 'http://127.0.0.1:9712/v1',
    provider: null,
    vision: false,
    pdf: false,
    tools: true,
    temperature: null,
    effort: null,
    maxToolRounds: 100,
    retries: 0,
    maxTokens: null,
    contextWindow: null
  }
  const provider = providerView({ id: providerId }, [config])
  const model = projectModel(provider, name, {}, config)
  return { config, model, provider }
}

describe('原版模型与用户选项', () => {
  it('网络搜索只在当前用户选择的受支持路由启用', () => {
    const { config, model, provider } = pair('openrouter', 'openRouter', 'deepseek/deepseek-v4.1-flash-1214')
    const webSearch = { maxResults: 12, excludeDomains: ['https://Example.org/*'], modelToolsPreferred: true }
    const active = configure(config, model, provider, { webSearch }).config
    expect(active.options?.webSearch).toMatchObject({ maxResults: 12, excludedDomains: ['example.org'], fetch: true })
    expect(configure(active, model, provider, {}).config.options?.webSearch).toBeUndefined()
    const client = { search: 'approved-search', fetch: 'approved-fetch' }
    const tools = (modelToolsPreferred: boolean, enabled: Partial<typeof client>) =>
      configure(active, model, provider, { webSearch: { ...webSearch, modelToolsPreferred, client: enabled } }).config
    expect(tools(true, client).options?.clientWeb).toBeUndefined()
    const local = tools(false, client)
    expect(local.options?.clientWeb).toEqual(client)
    expect(local.options?.webSearch).toBeUndefined()
    expect(configure(local, model, provider, {}).config.options?.clientWeb).toBeUndefined()
    const fetchOnly = tools(false, { fetch: client.fetch })
    expect(fetchOnly.options?.clientWeb).toEqual({ fetch: client.fetch })
    expect(fetchOnly.options?.webSearch).toBeUndefined()
    expect(tools(false, { search: client.search }).options?.clientWeb).toEqual({ search: client.search })
    expect(() =>
      configure(config, model, provider, { webSearch: { ...webSearch, modelToolsPreferred: false } })
    ).toThrow('内置工具')
    const unsupported = pair('deepseek', 'deepSeek', 'deepseek-flash')
    expect(() => configure(unsupported.config, unsupported.model, unsupported.provider, { webSearch })).toThrow(
      '网络搜索'
    )
  })

  it('Astra 的本地工具上限为零时，助手默认轮数不能重新开启调用', () => {
    const { config, model, provider } = pair('openrouter', 'openRouter', 'openai/gpt-6.3-astra')
    const selection = { proModeModelId: model.id }
    for (const tools of [false, true]) {
      const saved = { ...config, tools, maxToolRounds: 0, maxTokens: 1024 }
      expect(configure(saved, model, provider, selection, DEFAULT_ASSISTANT_SETTINGS).config).toMatchObject({
        tools,
        maxToolRounds: 0,
        retries: 0,
        maxTokens: 1024,
        effort: 'pro'
      })
    }
    const settings = { ...DEFAULT_ASSISTANT_SETTINGS, maxToolCalls: 3 }
    expect(configure(config, model, provider, selection, settings).config.maxToolRounds).toBe(3)
  })

  it.each([
    ['openrouter', 'openRouter', 'openai/gpt-6.3-astra'],
    ['openai', 'responses', 'gpt-6.3-astra']
  ] as const)('在 %s 的 Astra Pro 路径保留原账号和传输目标', (id, protocol, slug) => {
    const { config, model, provider } = pair(id, protocol, slug)
    expect(model.id).toBe(id + '::' + slug)
    const selected = configure(
      config,
      model,
      provider,
      { proModeModelId: model.id, reasoningEffort: 'low' },
      { ...DEFAULT_ASSISTANT_SETTINGS, reasoning_effort: 'high' }
    )
    expect(selected.pro).toBe(false)
    expect(selected.config).toMatchObject({
      effort: 'pro',
      protocol,
      id: config.id,
      endpoint: config.endpoint,
      model: slug
    })
    expect(config.effort).toBeNull()
    expect(configure(config, model, provider, { reasoningEffort: 'xhigh' }).config.effort).toBe('xhigh')
    expect(configure(config, model, provider, { reasoningEffort: 'none' }).config.effort).toBeNull()
    if (id === 'openai')
      expect(configure(config, model, provider, { fastMode: true }).config.options?.serviceTier).toBe('priority')
  })
  it('OpenRouter 手动上限优先，停用限额时让 Rust 根据上游判断', () => {
    const { config, model, provider } = pair('openrouter', 'openRouter', 'deepseek/deepseek-v4.1-flash-1214')
    model.maxOutputTokens = 65536
    provider.settings.openRouterUpstreams = { [config.model]: 'DeepSeek' }
    config.provider = { zdr: true }
    const normal = configure(config, model, provider, { serviceTier: 'fast' })
    expect(normal.config.provider).toEqual({
      only: ['DeepSeek'],
      order: ['DeepSeek'],
      zdr: true,
      allow_fallbacks: false
    })
    expect(normal.config.options?.serviceTier).toBe('priority')
    expect(configure(config, model, provider, {}).config.options?.serviceTier).toBe('default')
    expect(normal.config.maxTokens).toBeNull()
    config.maxTokens = 72000
    expect(configure(config, model, provider, {}).config.maxTokens).toBe(72000)
    expect(
      configure(
        config,
        model,
        provider,
        {},
        {
          ...DEFAULT_ASSISTANT_SETTINGS,
          customParameters: [{ name: 'maxOutputTokens', type: 'number', value: 99000 }]
        }
      ).config.maxTokens
    ).toBe(72000)
    const collab = configure(config, { ...model, proModeHarness: true }, provider, { proModeModelId: model.id })
    expect(collab.pro).toBe(true)
    expect(collab.config.effort).toBe('max')
  })
  it('普通自定义模型继承助手设置和 JSON，自定义数值不能取消上限', () => {
    const { config, model, provider } = pair('custom', 'chat', 'local')
    const result = configure(
      config,
      model,
      provider,
      {},
      {
        ...DEFAULT_ASSISTANT_SETTINGS,
        enableTemperature: true,
        temperature: 0.4,
        enableTopP: true,
        topP: 0.8,
        maxToolCalls: 3,
        customParameters: [
          { name: 'maxOutputTokens', type: 'number', value: 91 },
          { name: 'stopSequences', type: 'json', value: '["END"]' }
        ]
      },
      5
    )
    expect(result.config).toMatchObject({
      temperature: 0.4,
      options: { topP: 0.8, customParameters: { stopSequences: ['END'] } },
      maxToolRounds: 3,
      maxTokens: 91,
      retries: 5
    })
    expect(() =>
      configure(
        config,
        model,
        provider,
        {},
        {
          ...DEFAULT_ASSISTANT_SETTINGS,
          customParameters: [{ name: 'max_tokens', type: 'number', value: 0 }]
        }
      )
    ).toThrow('正整数')
  })
  it('推理档位按模型能力就近选择，显式默认覆盖助手档位', () => {
    const { config, model, provider } = pair('openrouter', 'openRouter', 'deepseek/deepseek-v4.1-flash-1214')
    const settings = { ...DEFAULT_ASSISTANT_SETTINGS, reasoning_effort: 'low' as const }
    expect(configure(config, model, provider, {}, settings).config.effort).toBe('low')
    expect(configure(config, model, provider, { reasoningEffort: 'default' }, settings).config.effort).toBeNull()
    expect(configure(config, model, provider, { reasoningEffort: 'medium' }, settings).config.effort).toBe('high')
  })
})

describe('模型目录和上游', () => {
  it('保留原 API 句柄并以合法的唯一 ID 去重，兼容 Anthropic 展示名', () => {
    const items = catalogModels('anthropic', [
      { id: 'chat#alias?', display_name: '聊天' },
      { id: 'chat#alias?', display_name: '重复' }
    ])
    expect(items).toHaveLength(1)
    expect(items[0]).toMatchObject({ id: 'anthropic::chatalias', apiModelId: 'chat#alias?', name: '聊天' })
    expect(ModelSchema.parse(items[0]).id).toBe('anthropic::chatalias')
    expect(() => catalogModels('custom', [{ noid: 0 }])).toThrow('ID')
  })
  it('解析真实字段形状的上游能力、推理档位和价格', () => {
    const [item] = catalogModels('openrouter', [
      {
        id: 'provider/text',
        architecture: { input_modalities: ['text', 'image', 'file'], output_modalities: ['text'] },
        supported_parameters: ['tools', 'reasoning'],
        context_length: 1048576,
        top_provider: { max_completion_tokens: 393216 },
        reasoning: { supported_efforts: ['high', 'low', 'none'], default_effort: 'high' },
        pricing: { prompt: '0.000001', completion: '0.000002' }
      }
    ])
    const model: Model = ModelSchema.parse(item)
    expect(model.capabilities).toEqual(
      expect.arrayContaining(['reasoning', 'function-call', 'file-input', 'image-recognition'])
    )
    expect(model.reasoning?.selectableEfforts).toEqual(['none', 'low', 'high'])
    expect(model.maxOutputTokens).toBe(393216)
    expect(model.pricing?.output?.perMillionTokens).toBe(2)
  })
  it('多模型预设取可用上游交集且尊重仅允许和排除设置', () => {
    expect(protocols(['/api/v1/messages', '/api/v1/responses'])).toEqual([
      ENDPOINT_TYPE.OPENAI_RESPONSES,
      ENDPOINT_TYPE.ANTHROPIC_MESSAGES
    ])
    const active = { provider_name: 'OpenAI', tag: 'OpenAI', status: 0 }
    const unavailable = { provider_name: 'Other', tag: 'other', status: 1 }
    const trial = { provider_name: 'Trial', tag: 'trial/slow', status: 0 }
    expect(
      commonUpstreams(
        [
          [active, unavailable, trial],
          [active, { ...unavailable, status: 0 }, trial]
        ],
        { only: ['openai', 'other', 'trial'], ignore: ['trial'] }
      )
    ).toEqual([{ id: 'openai', name: 'OpenAI' }])
  })
})
