import * as z from 'zod'

import { MISSING_ATTACHMENT_NOTICE } from '@renderer/components/chat/messages/blocks/messagePartPresentation'
import { getMessageListPartId } from '@renderer/components/chat/messages/utils/messageListItem'
import { sharedMessageToUIMessage } from '@renderer/utils/message/messageProjection'
import type {
  CherryMessagePart,
  CherryUIMessage,
  AssistantTurnOptions,
  FileUIPart,
  Message,
  MessageSnapshot,
  MessageStats,
  MessageStatus
} from '@shared/data/types/message'
import { isUniqueModelId, ServiceTierSelectionSchema } from '@shared/data/types/model'
import { createClearContextPart } from '@shared/data/types/uiParts'
import { ReasoningEffortOptionSchema } from '@shared/types/aiSdk'

import { isActive, type Message as RustMessage, type Status, type Usage } from '../../src/types'
import type { Bridge } from '../contract'
import { fileParts } from '../files/registry'
import { approvalId, getToolInfo, toolOutput, type ToolSegment } from '../mcp/approval'
import { toModelId } from '../providers/identity'
import { messageCosts } from './pricing'
import { proThinkingTokens, toProDetails } from './pro'
import { performanceStats, thoughtMetadata } from './timing'

export interface ProjectionOptions {
  assistant?: Pick<MessageSnapshot, 'id' | 'name' | 'emoji' | 'avatarFileId'>
  rootId?: string | null
  modelId?: string
  fileParts?: FileUIPart[]
  isActiveBranch?: boolean
}

// The original renderer expects a virtual root. Rust stores top-level messages with a null parent.
export function rootId(topicId: string): string {
  return topicId === 'default' ? '00000000-0000-4000-8000-000000000000' : topicId
}

export function toGroupId(groupId?: string | null): number {
  if (!groupId) return 0
  // DataApi writes numeric group IDs as hex. Native groups use the UUID's 48-bit node field.
  if (/^[0-9a-f]{1,13}$/i.test(groupId)) return Number.parseInt(groupId, 16)
  const node = groupId.split('-').at(-1)!
  if (/^[0-9a-f]{12}$/i.test(node)) return Number.parseInt(node, 16) + 1
  return Number.parseInt(node.slice(-10), 36) || 1
}

const statuses: Record<Status, MessageStatus> = {
  streaming: 'pending',
  running: 'pending',
  approval: 'pending',
  complete: 'success',
  stopped: 'paused',
  interrupted: 'error',
  length: 'error',
  error: 'error'
}

export function toStatus(status: Status): MessageStatus {
  return statuses[status]
}

export function toStats(
  usage: Usage,
  rounds: readonly Usage[] = [],
  message?: Pick<RustMessage, 'usagePricing' | 'summaryModels'>
): MessageStats {
  const { input, output, cached, reasoning, cost } = usage
  const stats: MessageStats = {
    inputTokens: input,
    outputTokens: output,
    totalTokens: input + output,
    inputTokenDetails: {
      cacheReadTokens: cached,
      ...(usage.cacheWritten != null && { cacheWriteTokens: usage.cacheWritten })
    },
    outputTokenDetails: { reasoningTokens: reasoning }
  }
  if (rounds.length) stats.requestCount = rounds.length
  const pricing = message?.usagePricing
  if (rounds.length && pricing) {
    Object.assign(stats, messageCosts(rounds, pricing, message?.summaryModels))
  } else if (cost != null) {
    const reported = rounds.filter((round) => round.cost != null).length
    stats.costs = [{ currency: 'USD', amount: cost, providerReportedRequestCount: reported, computedRequestCount: 0 }]
  }
  return stats
}

function toolPart(message: RustMessage, segment: ToolSegment, waiting: boolean): CherryMessagePart {
  const { call, approved, status, result, progress } = segment
  const id = approvalId(message.id, call.id)
  const web = call.name === 'web_search' || call.name === 'web_fetch'
  const tool = web ? { id: call.name, name: call.name, type: 'builtin' } : { ...getToolInfo(call.name), type: 'mcp' }
  const common = {
    type: 'dynamic-tool' as const,
    toolCallId: call.id,
    toolName: call.name,
    input: call.arguments,
    callProviderMetadata: { cherry: { tool } }
  }
  const approval = approved === true ? { id, approved: true as const } : undefined
  if (waiting) return { ...common, state: 'approval-requested', approval: { id } }
  if (status === 'success') {
    if (web && result) {
      try {
        return { ...common, type: `tool-${call.name}`, state: 'output-available', output: JSON.parse(result) }
      } catch {
        return { ...common, state: 'output-available', output: result }
      }
    }
    return { ...common, state: 'output-available', output: toolOutput(segment), approval }
  }
  if (status === 'rejected') {
    return { ...common, state: 'output-denied', approval: { id, approved: false, reason: result ?? undefined } }
  }
  if (status === 'pending' && isActive(message)) {
    return { ...common, state: 'input-streaming' }
  }
  if (status === 'running' && isActive(message)) {
    if (progress) {
      return {
        ...common,
        state: 'output-available',
        preliminary: true,
        approval,
        output: { isError: false, content: [{ type: 'text', text: progress }] }
      }
    }
    return { ...common, state: 'input-available' }
  }
  const failure =
    status === 'uncertain' || status === 'running'
      ? '工具执行结果未知，请先核实。'
      : status === 'pending'
        ? '工具尚未执行。'
        : status === 'cancelled'
          ? '已取消执行。'
          : '工具执行失败。'
  return { ...common, state: 'output-error', errorText: result || failure, approval }
}

const translationPart = z.object({
  type: z.literal('data-translation'),
  id: z.string().optional(),
  data: z.object({
    content: z.string(),
    targetLanguage: z.string(),
    sourceLanguage: z.string().optional(),
    sourceBlockId: z.string().optional()
  })
})

export function toParts(message: RustMessage, options: ProjectionOptions = {}): CherryMessagePart[] {
  if (message.contextBoundary) return [createClearContextPart()]
  if (message.awaitingInput) return []
  const { role, segments, status } = message
  const parts: CherryMessagePart[] = []
  const waiting =
    status === 'approval'
      ? segments.findIndex((s) => s.kind === 'tool' && s.status === 'pending' && s.approved == null)
      : -1
  let afterTools = false
  let thoughtIndex = 0
  for (let i = 0; i < segments.length; i++) {
    const part = segments[i]
    if (role === 'assistant' && (!parts.length || (afterTools && part.kind !== 'tool'))) {
      parts.push({ type: 'step-start' })
    }
    afterTools = part.kind === 'tool'
    if (part.kind === 'tool') {
      parts.push(toolPart(message, part, i === waiting))
    } else if (part.kind === 'notice') {
      if (part.text.startsWith(MISSING_ATTACHMENT_NOTICE)) {
        parts.push({ type: 'data-imported-status', data: { status: part.text } })
        continue
      }
      const retry = /重试（(\d+)\/\d+）$/.exec(part.text)
      if (retry) {
        if (i === segments.length - 1 && status === 'streaming' && message.model) {
          parts.push({
            type: 'data-retry',
            data: {
              state: 'retrying',
              modelId: options.modelId ?? toModelId(message.model),
              attempt: Number(retry[1]) + 1,
              reason: part.text
            }
          })
        }
      } else {
        parts.push({ type: 'data-compact', data: { content: part.text, compactedContent: '' } })
      }
    } else {
      // Keep Markdown, LaTeX and code exactly as received. Only contiguous chunks form one document.
      const first = i
      let text = part.text
      while (i + 1 < segments.length) {
        const next = segments[i + 1]
        if (next.kind !== part.kind) break
        text += next.text
        i++
      }
      const state = status === 'streaming' && i === segments.length - 1 ? 'streaming' : 'done'
      if (part.kind === 'text') parts.push({ type: 'text', text, state })
      else {
        const count = i - first + 1
        const providerMetadata = thoughtMetadata(message, thoughtIndex, count, state === 'streaming')
        // A resumed reply may still end in the prior thought while waiting for its first new delta.
        const live = state === 'streaming' && (!message.timings || providerMetadata?.cherry.startedAt != null)
        parts.push({
          type: 'reasoning',
          text,
          state: live ? 'streaming' : 'done',
          ...(providerMetadata && { providerMetadata })
        })
        thoughtIndex += count
      }
    }
  }
  if (message.attachments.length) parts.push(...(options.fileParts ?? fileParts(message)))
  for (const translation of message.translations ?? []) {
    const part = translationPart.safeParse(translation)
    if (part.success) parts.push(part.data)
  }
  const error =
    message.error ||
    (status === 'length'
      ? '已达输出上限。'
      : status === 'interrupted'
        ? '生成中断。'
        : status === 'error'
          ? '生成失败。'
          : undefined)
  if (error) {
    // Interruptions without a provider finish reason carry Rust transport diagnostics, including literal [DONE].
    const local = status === 'interrupted' && !message.finishReason
    parts.push({
      type: 'data-error',
      data: { message: error, code: message.finishReason ?? status, ...(local && { errorSource: 'local' }) }
    })
  }
  return parts
}

function searchableText(message: RustMessage) {
  const text: string[] = []
  for (const segment of message.segments) {
    if (segment.kind === 'text' || segment.kind === 'thinking') text.push(segment.text)
    if (segment.kind === 'tool') {
      text.push(segment.call.name)
      if (segment.result != null) text.push(segment.result)
    }
  }
  for (const file of message.attachments) text.push(file.name)
  return text.join('\n')
}

export function toMessage(message: RustMessage, options: ProjectionOptions = {}): Message {
  const { id, topicId, role, model, usage, roundUsage } = message
  const modelId = options.modelId ?? (model ? toModelId(model) : null)
  const pro = message.pro != null || model?.effort === 'pro'
  const proDetails = toProDetails(message)
  const thinkingTokens =
    proThinkingTokens(message.pro) ?? (usage.reasoning > 0 ? { count: usage.reasoning, estimated: false } : undefined)
  const turnOptions: AssistantTurnOptions = {}
  if (pro && isUniqueModelId(modelId)) turnOptions.proModeModelId = modelId
  else if (model?.effort) {
    const effort = ReasoningEffortOptionSchema.safeParse(model.effort)
    if (effort.success) turnOptions.reasoningEffort = effort.data
  }
  if (model?.options?.serviceTier) {
    const tier = ServiceTierSelectionSchema.safeParse(model.options.serviceTier)
    if (tier.success) turnOptions.serviceTier = tier.data
  }
  if (model?.options?.fastMode != null) turnOptions.fastMode = model.options.fastMode
  const createdAt = new Date(message.createdAt).toISOString()
  const siblingsGroupId = toGroupId(message.groupId)
  const canResume =
    role === 'assistant' &&
    message.status !== 'complete' &&
    !isActive(message) &&
    !message.toolResumeBlocked &&
    !message.segments.some((part) => part.kind === 'tool' && (part.status === 'running' || part.status === 'uncertain'))
  const measured =
    roundUsage.length || usage.input || usage.output || usage.reasoning || usage.cached || usage.cost != null
  const performance = performanceStats(message)
  const author = options.assistant
  const snapshot =
    author && model && modelId
      ? {
          id: author.id,
          name: author.name,
          emoji: author.emoji,
          avatarFileId: author.avatarFileId,
          model: { id: model.model, name: model.name || model.model, provider: modelId.split('::')[0] }
        }
      : null
  return {
    id,
    topicId,
    role,
    modelId,
    siblingsGroupId,
    parentId: message.parentId ?? (options.rootId === undefined ? rootId(topicId) : options.rootId),
    createdAt,
    updatedAt: message.timings?.completedAt != null ? new Date(message.timings.completedAt).toISOString() : createdAt,
    status: toStatus(message.status),
    messageSnapshot: snapshot,
    searchableText: searchableText(message),
    stats: measured ? { ...toStats(usage, roundUsage, message), ...performance } : (performance ?? null),
    data: {
      parts: toParts(message, options),
      ...(role === 'assistant' && { canResume }),
      ...(model && { modelSelection: siblingsGroupId ? 'explicit' : 'default' }),
      ...(pro && { proMode: true, proDetails }),
      ...(Object.keys(turnOptions).length && { turnOptions }),
      ...(thinkingTokens && { thinkingTokens })
    }
  }
}

export function toUIMessage(message: RustMessage, options: ProjectionOptions = {}): CherryUIMessage {
  const row = sharedMessageToUIMessage(toMessage(message, options))
  row.partIds = row.parts.map((_, index) => getMessageListPartId(row, index))
  if (options.isActiveBranch !== undefined) row.metadata!.isActiveBranch = options.isActiveBranch
  return row
}

export const install: (bridge: Bridge) => void = () => {
  // Conversion is shared by DataApi and stream subscriptions, with no routes of its own.
}
