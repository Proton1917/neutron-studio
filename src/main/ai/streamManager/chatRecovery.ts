import { setTimeout as delay } from 'node:timers/promises'

import { isToolUIPart } from 'ai'

import { application } from '@application'
import { collectPersistedOutputPaths } from '@main/ai/messages/persistedOutputRendering'
import type { CherryMessagePart, CherryUIMessage } from '@shared/data/types/message'

import type { AiStreamRequest } from '../types'

export function completedTool(part: Extract<CherryMessagePart, { toolCallId: string }>) {
  return (
    (part.state === 'output-available' && !part.preliminary) ||
    part.state === 'output-error' ||
    part.state === 'output-denied'
  )
}

/** 完整的工具轮次保留原始签名和调用 ID。末轮只保留用户已看到的正文。 */
export function chatCheckpoint(parts: CherryMessagePart[]) {
  let toolRounds = 0
  let stepHasTool = false
  let boundary = 0
  for (const [index, part] of parts.entries()) {
    if (part.type === 'file' || part.type === 'data-video') return undefined
    if (part.type === 'step-start') {
      stepHasTool = false
    } else if (isToolUIPart(part)) {
      if (!completedTool(part)) return undefined
      if (!stepHasTool) toolRounds++
      stepHasTool = true
      boundary = index + 1
    }
  }
  const text = parts
    .slice(boundary)
    .flatMap((part) => (part.type === 'text' ? [part.text] : []))
    .join('')
  const retained = parts.slice(0, boundary).filter((part) => part.type !== 'data-retry' && part.type !== 'data-error')
  if (text.trim()) {
    retained.push({ type: 'step-start' }, { type: 'text', text, state: 'done' })
  }
  return { parts: retained, toolRounds, continueText: Boolean(text.trim()) }
}

export function resumeChatRequest<T extends AiStreamRequest>(
  request: T,
  message: CherryUIMessage,
  checkpoint: NonNullable<ReturnType<typeof chatCheckpoint>>
): T {
  const messages = request.messages ?? []
  const history = messages.at(-1)?.id === message.id ? messages.slice(0, -1) : messages
  const seed = { ...message, parts: checkpoint.parts }
  const retained = request.retainedContext
  return {
    ...request,
    messages: checkpoint.parts.length ? [...history, seed] : history,
    resume: { toolRounds: checkpoint.toolRounds, continueText: checkpoint.continueText },
    ...(retained && {
      retainedContext: {
        fileAttachments: retained.fileAttachments,
        persistedOutputPaths: new Set([...retained.persistedOutputPaths, ...collectPersistedOutputPaths([seed])])
      }
    })
  }
}

/** SDK 会为续写另建文本块。合并相邻正文，保留同一段的 Markdown 和公式。 */
export function joinResumedText(message: CherryUIMessage, prefixLength: number): CherryUIMessage {
  const parts = message.parts
  const prefix = parts[prefixLength - 1]
  if (prefix?.type !== 'text') return message
  let index = prefixLength
  while (parts[index]?.type === 'step-start' || parts[index]?.type === 'reasoning') index++
  const suffix = parts[index]
  if (suffix?.type !== 'text') return message
  return {
    ...message,
    parts: [
      ...parts.slice(0, prefixLength - 1),
      ...parts.slice(prefixLength, index).filter((part) => part.type !== 'step-start'),
      { ...suffix, text: prefix.text + suffix.text },
      ...parts.slice(index + 1)
    ]
  }
}

/** 离线时只检查本机网络状态，恢复连接后再消耗请求次数。 */
export async function waitForChatRetry(delayMs: number, signal: AbortSignal) {
  try {
    await delay(delayMs, undefined, { signal })
    const network = application.get('NetworkService')
    const deadline = performance.now() + 120_000
    while (!network.isOnline()) {
      if (performance.now() >= deadline) return false
      await delay(1_000, undefined, { signal })
    }
    return !signal.aborted
  } catch (error) {
    if (signal.aborted) return false
    throw error
  }
}
