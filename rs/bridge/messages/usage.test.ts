import { expect, test } from 'vitest'

import { AiUsageRecordEntrySchema } from '@shared/data/types/aiUsageRecord'

import { entries, stats, timeline } from './usage'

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
