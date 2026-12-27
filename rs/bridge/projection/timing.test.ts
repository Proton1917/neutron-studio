import { expect, it } from 'vitest'

import {
  buildMessagePerformanceViewModel,
  getMessageModelTokensPerSecond
} from '@renderer/components/chat/messages/frame/messagePerformance'
import { AiUsageRecordListQuerySchema } from '@shared/data/api/schemas/aiUsageRecords'
import { MessageSchema } from '@shared/data/types/message'
import { readCherryMeta } from '@shared/data/types/uiParts'

import type { Message, MessageTimings } from '../../src/types'
import { entries, list } from '../messages/usage'
import { toMessage, toParts } from './index'

const start = Date.parse('2026-12-26T00:00:00Z')
const usage = { input: 30, output: 24, reasoning: 12, cached: 0, cost: null }
const first = { completedAt: start + 2000, timeCompletionMs: 2000, timeFirstTokenMs: 500, timeThinkingMs: 1000 }
const second = { completedAt: start + 96000, timeCompletionMs: 3500, timeFirstTokenMs: 1000, timeThinkingMs: 500 }
const call = { toolCallId: 'py', toolName: 'python_execute' }
const timings: MessageTimings = {
  startedAt: start,
  completedAt: second.completedAt,
  rounds: [first, second],
  spans: [
    { ...call, kind: 'approval-wait', startedAt: start + 2000, completedAt: start + 7000 },
    { ...call, kind: 'tool-execution', startedAt: start + 7000, completedAt: start + 12000 }
  ],
  thinking: [
    { durationMs: 1000, startedAt: null },
    { durationMs: 500, startedAt: null }
  ]
}
const message: Message = {
  id: '02350000-0000-4000-8000-000000000002',
  topicId: 'default',
  role: 'assistant',
  parentId: 'q',
  createdAt: start,
  sequence: 2,
  revision: 1,
  attemptId: 'a',
  groupId: null,
  model: null,
  segments: [
    { kind: 'thinking', text: '分解' },
    { kind: 'thinking', text: '核对' },
    { kind: 'text', text: '7' }
  ],
  status: 'complete',
  error: null,
  finishReason: 'stop',
  attachments: [],
  pro: null,
  usage: { ...usage, output: 48, input: 60, reasoning: 24 },
  roundUsage: [usage, usage],
  remainingRounds: 8
}
const receipt = {
  ...message,
  row: 1,
  configId: 'openrouter::flash',
  modelId: 'flash',
  name: 'Flash',
  protocol: 'openRouter' as const,
  sourceId: 'math',
  sourceName: '数学家'
}

it('uses only measured generation intervals for TPS and leaves idle gaps outside reasoning and tool lanes', () => {
  const row = MessageSchema.parse(toMessage({ ...message, timings }))
  const records = entries([{ ...receipt, roundTimings: timings.rounds }])
  expect(getMessageModelTokensPerSecond(row.stats!)).toBe(12)
  const view = buildMessagePerformanceViewModel(row.stats!, records)
  expect(view.totalDurationMs).toBe(96000)
  expect(view.timeFirstTokenMs).toBe(500)
  expect(view.intervals.map((i) => [i.lane, i.completedAt - i.startedAt])).toEqual([
    ['model', 2000],
    ['model', 3500],
    ['approval', 5000],
    ['tool', 5000],
    ['other', 80500]
  ])
  const part = row.data.parts!.find((p) => p.type === 'reasoning')!
  expect(readCherryMeta(part)?.thinkingMs).toBe(1500)
  expect(Date.parse(row.updatedAt)).toBe(second.completedAt)
})

it('does not impute timing for legacy or unfinished calls and measures later receipts independently', () => {
  expect(toMessage(message).stats?.runtimeTiming).toBeUndefined()
  expect(getMessageModelTokensPerSecond(toMessage(message).stats!)).toBeUndefined()
  const partial = {
    ...timings,
    rounds: [null, second],
    thinking: [
      { durationMs: 1000, startedAt: null },
      { startedAt: start + 95000, durationMs: null }
    ]
  }
  const parts = toParts({ ...message, status: 'streaming', timings: partial, segments: message.segments.slice(0, 2) })
  const reasoning = parts.find((p) => p.type === 'reasoning')!
  expect(readCherryMeta(reasoning)).toMatchObject({ thinkingMs: 1000, startedAt: start + 95000 })
  const waiting = toParts({ ...message, status: 'streaming', timings: partial, segments: message.segments.slice(0, 1) })
  expect(waiting.find((p) => p.type === 'reasoning')?.state).toBe('done')
  const row = toMessage({ ...message, timings: partial })
  expect(getMessageModelTokensPerSecond(row.stats!)).toBe(9.6)
  expect(entries([{ ...receipt, roundTimings: partial.rounds }])[0].timeCompletionMs).toBeNull()
})

it('sorts first-token latency and generation speed numerically with unknown timings last', () => {
  const rows = entries([
    { ...receipt, roundTimings: timings.rounds },
    { ...receipt, id: 'other', roundUsage: [] }
  ])
  const sorted = (sortBy: string, sortOrder: string) =>
    list(rows, AiUsageRecordListQuerySchema.parse({ sortBy, sortOrder })).items.map((r) => r.timeFirstTokenMs)
  expect(sorted('tokensPerSecond', 'asc')).toEqual([1000, 500, null])
  expect(sorted('timeFirstTokenMs', 'asc')).toEqual([500, 1000, null])
  expect(sorted('tokensPerSecond', 'desc')).toEqual([500, 1000, null])
  expect(entries([{ ...receipt, roundTimings: timings.rounds }], start + 5000).map((r) => r.timeFirstTokenMs)).toEqual([
    1000
  ])
})
