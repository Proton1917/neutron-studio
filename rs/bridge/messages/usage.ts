import { invoke } from '@tauri-apps/api/core'

import {
  AiUsageRecordListQuerySchema,
  AiUsageRecordStatsQuerySchema,
  AiUsageRecordTimelineQuerySchema,
  type AiUsageRecordGroupBy,
  type AiUsageRecordListQuery,
  type AiUsageRecordListResponse,
  type AiUsageRecordStatsGroupIdentity,
  type AiUsageRecordStatsMetrics,
  type AiUsageRecordStatsQuery,
  type AiUsageRecordStatsResponse,
  type AiUsageRecordTimelineQuery,
  type AiUsageRecordTimelineResponse
} from '@shared/data/api/schemas/aiUsageRecords'
import type { AiUsageRecordEntry as Entry } from '@shared/data/types/aiUsageRecord'
import type { Currency } from '@shared/data/types/model'

import type { Message, Protocol, RoundTiming, Usage, UsagePricing } from '../../src/types'
import type { DataHandler } from '../contract'
import { priceUsage } from '../projection/pricing'
import { generationMs } from '../projection/timing'
import { providerId } from '../providers/identity'

interface Receipt {
  id: string
  row: number
  sourceId: string
  sourceName: string
  createdAt: number
  configId: string
  modelId: string
  name: string
  protocol: Protocol
  usage: Usage
  roundUsage: Usage[]
  usagePricing?: UsagePricing
  summaryModels?: Message['summaryModels']
  roundTimings?: (RoundTiming | null)[]
}

// The renderer expects UUIDv7 keys. Keep the same row and round stable across pages and restarts.
function entryId(row: Receipt, round: number) {
  const time = row.createdAt.toString(16).padStart(12, '0')
  const key = row.id.match(/-([a-f\d]{12})$/i)?.[1] ?? row.row.toString(16).padStart(12, '0')
  const seq = round.toString(16).padStart(6, '0')
  return time.slice(0, 8) + '-' + time.slice(8) + '-7' + seq.slice(0, 3) + '-8' + seq.slice(3) + '-' + key
}

export function entries(receipts: Receipt[], from?: number, to?: number): Entry[] {
  const rows: Entry[] = []
  for (const receipt of receipts) {
    const { configId, modelId, protocol, sourceId, sourceName, id, roundUsage } = receipt
    const primary = { id: configId, model: modelId, protocol, name: receipt.name, usagePricing: receipt.usagePricing }
    const rounds = roundUsage.length ? roundUsage : [receipt.usage]
    rounds.forEach(({ input, output, cached, cacheWritten, reasoning, cost }, i) => {
      const model = receipt.summaryModels?.[i] ?? primary
      const timing = receipt.roundTimings?.[i]
      const completedAt = timing?.completedAt ?? receipt.createdAt
      if ((from != null && completedAt < from) || (to != null && completedAt > to)) return
      rows.push({
        id: entryId(receipt, i),
        requestId: id + '/' + i,
        requestCount: 1,
        recordKind: roundUsage.length ? 'invocation' : 'legacy-aggregate',
        modality: 'language',
        messageId: id,
        messageKind: 'chat',
        modelId: model.model || null,
        modelName: model.name || null,
        providerId: providerId(model),
        providerName: null,
        sourceType: sourceId === '__unlinked__' ? null : 'assistant',
        sourceId: sourceId === '__unlinked__' ? null : sourceId,
        sourceName: sourceName || null,
        sourceIcon: null,
        apiKeyId: null,
        apiKeyMasked: null,
        apiKeyLabel: null,
        apiKeyAttribution: 'unknown',
        authMethod: null,
        inputTokens: input,
        outputTokens: output,
        totalTokens: input + output,
        reasoningTokens: reasoning,
        noCacheTokens: Math.max(0, input - cached - (cacheWritten ?? 0)),
        cacheReadTokens: cached,
        cacheWriteTokens: cacheWritten ?? null,
        imageCount: null,
        cost: cost ?? null,
        costCurrency: cost == null ? null : 'USD',
        costSource: cost == null ? null : 'provider',
        costBreakdown: null,
        pricingSnapshot: null,
        ...(roundUsage.length && model.usagePricing ? priceUsage(rounds[i], model.usagePricing) : {}),
        timeFirstTokenMs: timing?.timeFirstTokenMs ?? null,
        timeThinkingMs: timing?.timeThinkingMs ?? null,
        timeCompletionMs: timing?.timeCompletionMs ?? null,
        createdAt: new Date(completedAt).toISOString()
      })
    })
  }
  return rows
}

export function list(rows: Entry[], query: AiUsageRecordListQuery): AiUsageRecordListResponse {
  const keys = [
    'providerId',
    'modelId',
    'sourceType',
    'sourceId',
    'apiKeyId',
    'apiKeyAttribution',
    'authMethod',
    'messageKind',
    'messageId',
    'costCurrency'
  ] as const
  const selected = rows.filter((r) => keys.every((k) => query[k] === undefined || query[k] === r[k]))
  const value = (r: Entry) => {
    if (query.sortBy === 'timeFirstTokenMs') return r.timeFirstTokenMs
    if (query.sortBy === 'tokensPerSecond') {
      const ms = generationMs(r.timeCompletionMs, r.timeFirstTokenMs)
      return r.outputTokens && ms ? (r.outputTokens * 1000) / ms : null
    }
    if (query.sortBy === 'cost') return r.cost ?? 0
    if (query.sortBy === 'totalTokens') return r.totalTokens ?? 0
    return Date.parse(r.createdAt)
  }
  const direction = query.sortOrder === 'asc' ? 1 : -1
  selected.sort((a, b) => {
    const left = value(a),
      right = value(b)
    if (left == null && right != null) return 1
    if (left != null && right == null) return -1
    return (
      direction * ((left ?? 0) - (right ?? 0)) || b.createdAt.localeCompare(a.createdAt) || a.id.localeCompare(b.id)
    )
  })
  const start = query.cursor ? selected.findIndex((item) => item.id === query.cursor) + 1 : 0
  if (query.cursor && !start) throw new Error('用量记录已变更，请刷新后重试')
  const items = selected.slice(start, start + query.limit)
  return {
    items,
    total: selected.length,
    nextCursor: start + items.length < selected.length ? items.at(-1)?.id : undefined
  }
}

function identity(r: Entry, groupBy: AiUsageRecordGroupBy): AiUsageRecordStatsGroupIdentity {
  const {
    sourceType,
    sourceId,
    sourceName,
    sourceIcon,
    providerId,
    providerName,
    modelId,
    apiKeyId,
    apiKeyLabel,
    apiKeyMasked,
    apiKeyAttribution,
    authMethod
  } = r
  switch (groupBy) {
    case 'provider':
      return { groupBy, providerId, providerName }
    case 'source':
      return { groupBy, sourceType, sourceId, sourceName, sourceIcon }
    case 'model':
      return { groupBy, providerId, providerName, modelId }
    case 'apiKey':
      return { groupBy, providerId, providerName, apiKeyId, apiKeyLabel, apiKeyMasked, apiKeyAttribution, authMethod }
  }
}

function totals(rows: Entry[], currency?: Currency): AiUsageRecordStatsMetrics {
  const total = {
    costCurrency: currency ?? null,
    totalCost: 0,
    totalInputTokens: 0,
    totalOutputTokens: 0,
    totalTokens: 0,
    totalNoCacheTokens: 0,
    totalCacheReadTokens: 0,
    totalCacheWriteTokens: 0,
    recordCount: rows.length,
    requestCount: 0,
    estimatedRequestCount: 0,
    unpricedRequestCount: 0
  }
  for (const r of rows) {
    if (r.costCurrency === currency) total.totalCost += r.cost ?? 0
    total.totalInputTokens += r.inputTokens ?? 0
    total.totalOutputTokens += r.outputTokens ?? 0
    total.totalTokens += r.totalTokens ?? 0
    total.totalNoCacheTokens += r.noCacheTokens ?? 0
    total.totalCacheReadTokens += r.cacheReadTokens ?? 0
    total.totalCacheWriteTokens += r.cacheWriteTokens ?? 0
    total.requestCount += r.requestCount
    if (r.recordKind === 'legacy-aggregate') total.estimatedRequestCount += r.requestCount
    if (r.cost === null) total.unpricedRequestCount += r.requestCount
  }
  return total
}

function group(rows: Entry[], key: (entry: Entry) => string) {
  const groups = new Map<string, Entry[]>()
  for (const row of rows) {
    const name = key(row)
    const existing = groups.get(name)
    if (existing) existing.push(row)
    else groups.set(name, [row])
  }
  return groups
}

function ranked(rows: Entry[], query: AiUsageRecordStatsQuery) {
  const field = { requests: 'requestCount', tokens: 'totalTokens', cost: 'totalCost' } as const
  const metric = field[query.metric]
  const groups = group(rows, (r) => JSON.stringify(identity(r, query.groupBy)))
  return Array.from(groups, ([key, records]) => ({
    key,
    records,
    bucket: { ...identity(records[0], query.groupBy), ...totals(records, query.currency) }
  })).sort((a, b) => b.bucket[metric] - a.bucket[metric] || a.key.localeCompare(b.key))
}

export function stats(rows: Entry[], query: AiUsageRecordStatsQuery): AiUsageRecordStatsResponse {
  const rank = ranked(rows, query)
  return {
    buckets: rank.slice(0, query.limit).map((item) => item.bucket),
    totals: totals(rows, query.currency),
    other: totals(
      rank.slice(query.limit).flatMap((item) => item.records),
      query.currency
    )
  }
}

function day(row: Entry) {
  const d = new Date(row.createdAt)
  return new Date(d.getTime() - d.getTimezoneOffset() * 60000).toISOString().slice(0, 10)
}

export function timeline(rows: Entry[], query: AiUsageRecordTimelineQuery): AiUsageRecordTimelineResponse {
  const { groupBy, currency } = query
  const top = new Set(
    groupBy
      ? ranked(rows, { ...query, groupBy })
          .slice(0, query.limit)
          .map((g) => g.key)
      : []
  )
  const result: AiUsageRecordTimelineResponse = { buckets: [], costTotals: [], dailyCosts: [] }
  const allCosts = new Map<Currency, number>()
  for (const [date, items] of [...group(rows, day)].sort(([a], [b]) => a.localeCompare(b))) {
    const daily = new Map<Currency, number>()
    for (const item of items) {
      const unit = item.costCurrency
      if (!unit || item.cost === null) continue
      daily.set(unit, (daily.get(unit) ?? 0) + item.cost)
      allCosts.set(unit, (allCosts.get(unit) ?? 0) + item.cost)
    }
    for (const [unit, total] of daily) result.dailyCosts.push({ date, currency: unit, total })
    if (!groupBy) {
      result.buckets.push({ date, ...totals(items, currency) })
      continue
    }
    const byGroup = group(items, (row) => {
      const key = JSON.stringify(identity(row, groupBy))
      return top.has(key) ? key : 'other'
    })
    for (const [key, records] of byGroup) {
      const details = key === 'other' ? { isOther: true as const } : identity(records[0], groupBy)
      result.buckets.push({ date, ...details, ...totals(records, currency) })
    }
  }
  for (const [unit, total] of allCosts) result.costTotals.push({ currency: unit, total })
  return result
}

export const usage: DataHandler = async ({ method, params }, [, scope]) => {
  if (method !== 'GET') throw new Error('用量记录只支持读取')
  // This edition has no local agent sessions.
  if (scope === 'local') return { items: [] }
  const query =
    scope === 'timeline'
      ? AiUsageRecordTimelineQuerySchema.parse(params)
      : scope === 'stats'
        ? AiUsageRecordStatsQuerySchema.parse(params)
        : AiUsageRecordListQuerySchema.parse(params ?? {})
  const rows = entries(
    await invoke<Receipt[]>('usage_records', {
      from: query.from,
      to: query.to,
      messageId: 'messageId' in query ? query.messageId : undefined
    }),
    query.from,
    query.to
  )
  if ('sortBy' in query) return list(rows, query)
  if (scope === 'stats' && query.groupBy) return stats(rows, { ...query, groupBy: query.groupBy })
  return timeline(rows, query)
}
