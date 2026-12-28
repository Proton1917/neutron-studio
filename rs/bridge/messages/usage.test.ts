import { expect, test } from 'vitest'

import { AiUsageRecordEntrySchema } from '@shared/data/types/aiUsageRecord'

import { configure } from '../model/selection'
import { projectModel, providerView } from '../providers/catalog'
import { entries, list, stats, timeline } from './usage'

const usage = { input: 10, output: 2, cached: 3, reasoning: 1, cost: 0.25 }
const when = new Date('2026-11-01T00:00:00Z').valueOf()
const question = {
  id: 'a',
  row: 12,
  createdAt: when,
  sourceName: '数学家',
  sourceId: 'assistant',
  modelId: 'flash',
  configId: 'openrouter::flash',
  name: 'Flash',
  protocol: 'openRouter' as const,
  usage: { input: 20, output: 4, cached: 6, reasoning: 2, cost: 0.5 },
  roundUsage: [usage, usage]
}
const rows = entries([
  question,
  {
    ...question,
    id: 'b',
    row: 13,
    createdAt: when + 86400000,
    modelId: 'other',
    configId: 'openrouter::other',
    roundUsage: [],
    usage: { ...usage, cost: null }
  }
])
const query = {
  from: when,
  to: when + 2 * 86400000,
  groupBy: 'model' as const,
  limit: 1,
  metric: 'tokens' as const,
  currency: 'USD' as const
}

test('分轮和累计回执只算一次，缺测费用保留未知，摘要不含凭据', () => {
  const items = rows.map((row) => AiUsageRecordEntrySchema.parse(row))
  expect(items).toHaveLength(3)
  expect(new Set(items.map((row) => row.id)).size).toBe(3)
  expect(items.every((row) => row.apiKeyId === null && row.apiKeyMasked === null)).toBe(true)
  expect(items[2].cost).toBeNull()
  const result = stats(items, query)
  expect(result.totals).toMatchObject({
    totalTokens: 36,
    totalCost: 0.5,
    requestCount: 3,
    totalCacheReadTokens: 9,
    estimatedRequestCount: 1,
    unpricedRequestCount: 1
  })
  expect(result.buckets[0]).toMatchObject({ modelId: 'flash', totalTokens: 24, requestCount: 2 })
  expect(result.other.totalTokens).toBe(12)
})

test('时间线按整个区间排名并分开无报价和实际金额，人民币筛选不会重复美元金额', () => {
  const result = timeline(rows, query)
  expect(result.buckets[1]).toMatchObject({ isOther: true, unpricedRequestCount: 1 })
  expect(result.costTotals).toEqual([{ currency: 'USD', total: 0.5 }])
  expect(result.dailyCosts).toHaveLength(1)
  expect(stats(rows, { ...query, currency: 'CNY' }).totals.totalCost).toBe(0)
})

test('阶段摘要按实际回执归属快速模型，区分零费用和未报价', () => {
  const quick = { id: 'rs-provider/scope/other::fast', model: 'fast', name: 'Quick', protocol: 'chat' as const }
  const items = entries([
    {
      ...question,
      roundUsage: [usage, { ...usage, cost: null }, usage, { ...usage, cost: 0 }],
      summaryModels: { 1: quick, 3: quick }
    }
  ])
  expect(items[1]).toMatchObject({
    providerId: 'other',
    modelId: 'fast',
    modelName: 'Quick',
    cost: null,
    costSource: null
  })
  expect(items[3]).toMatchObject({ cost: 0, costSource: 'provider', costCurrency: 'USD' })
  const result = stats(items, { ...query, limit: 2 })
  expect(result.buckets).toEqual(
    expect.arrayContaining([
      expect.objectContaining({ providerId: 'openrouter', modelId: 'flash', requestCount: 2, totalCost: 0.5 }),
      expect.objectContaining({ providerId: 'other', modelId: 'fast', requestCount: 2, unpricedRequestCount: 1 })
    ])
  )
  const filtered = list(items, {
    providerId: 'other',
    sortBy: 'cost',
    costCurrency: 'USD',
    sortOrder: 'asc',
    limit: 10
  })
  expect(filtered.items.map((row) => row.cost)).toEqual([0])
})

test('报价优先，快速模型按自身快照估算，缺价、零价和未知用量分开', () => {
  const snapshot = {
    currency: 'USD' as const,
    capturedAt: new Date(when).toISOString(),
    inputPerMillionTokens: 2,
    outputPerMillionTokens: 8
  }
  const quick = { id: 'rs-provider/scope/other::fast', model: 'fast', name: 'Quick', protocol: 'chat' as const }
  const unpriced = { ...usage, input: 23, output: 13, cached: 0, cost: null }
  const priced = entries([
    {
      ...question,
      usagePricing: { snapshot, reportedCurrency: 'USD' },
      roundUsage: [
        unpriced,
        usage,
        { ...usage, cacheWritten: 2 },
        { ...usage, cost: 0 },
        unpriced,
        { ...unpriced, input: 0, output: 0 }
      ],
      summaryModels: {
        2: {
          ...quick,
          usagePricing: {
            snapshot: { ...snapshot, currency: 'CNY', cacheReadPerMillionTokens: 1, cacheWritePerMillionTokens: 7 }
          }
        },
        4: { ...quick, usagePricing: { snapshot: { ...snapshot, outputPerMillionTokens: undefined } } }
      }
    }
  ]).map((row) => AiUsageRecordEntrySchema.parse(row))
  expect(priced[0].cost).toBeCloseTo(0.00015, 12)
  expect(priced[0].costSource).toBe('computed')
  expect(priced[1]).toMatchObject({ cost: 0.25, costSource: 'provider', costCurrency: 'USD' })
  expect(priced[2]).toMatchObject({ costSource: 'computed', costCurrency: 'CNY', modelId: 'fast' })
  expect(priced[2]).toMatchObject({ noCacheTokens: 5, cacheReadTokens: 3, cacheWriteTokens: 2 })
  expect(priced[2].cost).toBeCloseTo((5 * 2 + 3 + 2 * 7 + 2 * 8) / 1e6, 12)
  expect(priced[3]).toMatchObject({ cost: 0, costSource: 'provider' })
  expect(priced[4].cost).toBeNull()
  expect(priced[5].cost).toBeNull()
  expect(stats(priced, query).totals.unpricedRequestCount).toBe(2)
})

test('回读已完成请求时使用发送时的快照，重新定价只影响新请求', () => {
  const config = {
    id: 'price::demo',
    name: '计费测试',
    model: 'demo',
    protocol: 'chat' as const,
    endpoint: 'http://127.0.0.1:9701/v1',
    temperature: null,
    maxTokens: null,
    contextWindow: null,
    effort: null,
    provider: null,
    vision: false,
    pdf: false,
    tools: false,
    retries: 0,
    maxToolRounds: 0
  }
  const provider = providerView({ id: 'price' }, [config])
  const model = projectModel(provider, 'demo', {}, config)
  model.pricing = { input: { currency: 'USD', perMillionTokens: 2 }, output: { currency: 'USD', perMillionTokens: 8 } }
  const previous = configure(config, model, provider, {}).config.options?.usagePricing
  model.pricing.input.perMillionTokens = 7
  const current = configure(config, model, provider, {}).config.options?.usagePricing
  const receipt = {
    ...question,
    configId: config.id,
    modelId: config.model,
    protocol: config.protocol,
    roundUsage: [{ ...usage, input: 23, output: 13, cached: 0, cost: null }]
  }
  const [oldPrice, newPrice] = entries([
    { ...receipt, usagePricing: previous },
    { ...receipt, usagePricing: current }
  ])
  expect(oldPrice.cost).toBeCloseTo(0.00015, 12)
  expect(newPrice.cost).toBeCloseTo(0.000265, 12)
})
