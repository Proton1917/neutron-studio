import { isToolUIPart } from 'ai'

import type { CherryMessagePart, MessageStatus } from '@shared/data/types/message'

export function completedTool(part: Extract<CherryMessagePart, { toolCallId: string }>) {
  return (
    (part.state === 'output-available' && !part.preliminary) ||
    part.state === 'output-error' ||
    part.state === 'output-denied'
  )
}

/** 主进程和消息菜单共用工具轮次边界。待审批或执行中的工具由原流程接管。 */
export function chatProgress(parts: readonly CherryMessagePart[]) {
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
  return { toolRounds, boundary }
}

export function canContinueReply(status: MessageStatus, parts: readonly CherryMessagePart[]) {
  // 旧版曾把工具执行后只返回思考的中断消息标成成功。
  if (status === 'success') {
    if (parts.at(-1)?.type !== 'reasoning' || parts.some((part) => part.type === 'text' && part.text.trim()))
      return false
    return Boolean(chatProgress(parts)?.toolRounds)
  }
  if (status !== 'paused' && status !== 'error') return false
  const progress = chatProgress(parts)
  return (
    !!progress &&
    (progress.toolRounds > 0 ||
      parts.some((part) => (part.type === 'text' || part.type === 'reasoning') && part.text.trim()))
  )
}
