import type { MessageStats, MessageRuntimeSpan } from '@shared/data/types/message'

import { isActive, type Message } from '../../src/types'
import { approvalId } from '../mcp/approval'

// Same provider-call denominator as AiUsageRecordService, including single-frame responses.
export function generationMs(completion: number | null, firstToken: number | null): number {
  if (!completion || completion <= 0) return 0
  return firstToken != null && firstToken < completion ? completion - firstToken : completion
}

export function performanceStats(message: Message): MessageStats | undefined {
  const timing = message.timings
  if (timing?.startedAt == null || (timing.completedAt == null && !isActive(message))) return
  const spans: MessageRuntimeSpan[] = timing.spans.map((span, index) => {
    const { toolCallId, toolName, startedAt, completedAt } = span
    const common = {
      id: message.id + ':span:' + index,
      toolCallId,
      toolName,
      startedAt,
      ...(completedAt != null && { completedAt })
    }
    return span.kind === 'approval-wait'
      ? { ...common, kind: span.kind, approvalId: approvalId(message.id, toolCallId) }
      : { ...common, kind: span.kind }
  })
  let measuredOutputTokens = 0
  let generationDurationMs = 0
  timing.rounds.forEach((round, index) => {
    const usage = message.roundUsage[index]
    if (!round || !usage) return
    const duration = generationMs(round.timeCompletionMs, round.timeFirstTokenMs)
    if (!duration) return
    measuredOutputTokens += usage.output
    generationDurationMs += duration
  })
  return {
    runtimeTiming: {
      startedAt: timing.startedAt,
      ...(timing.completedAt != null && { completedAt: timing.completedAt }),
      spans
    },
    ...(generationDurationMs > 0 && { providerPerformance: { measuredOutputTokens, generationDurationMs } })
  }
}

export function thoughtMetadata(message: Message, start: number, count: number, streaming: boolean) {
  const readings = message.timings?.thinking
  let thinkingMs: number | undefined
  let startedAt: number | undefined
  for (let index = start; index < start + count; index++) {
    const reading = readings?.[index]
    if (reading?.durationMs != null) thinkingMs = (thinkingMs ?? 0) + reading.durationMs
    if (streaming && reading?.startedAt != null) startedAt = reading.startedAt
  }
  if (thinkingMs === undefined && startedAt === undefined && message.pro == null) return
  return {
    cherry: {
      ...(thinkingMs !== undefined && { thinkingMs }),
      ...(startedAt !== undefined && { startedAt }),
      ...(message.pro != null && { reasoningKind: 'summary' })
    }
  }
}
