import { invoke } from '@tauri-apps/api/core'

import type { AiToolApprovalRespondRequest, AiToolResultRequest, AiToolResultResponse } from '@shared/ai/transport'
import { IpcError } from '@shared/ipc/errors/IpcError'

import type { Message } from '../../src/types'
import type { Bridge } from '../contract'
import { parseApprovalId, toolOutput, type ToolSegment } from './approval'

const previewBytes = 32 * 1024
const rangeBytes = 256 * 1024
const encoder = new TextEncoder()

export function toolResult(segment: ToolSegment | null, request: AiToolResultRequest): AiToolResultResponse {
  if (!segment || segment.call.id !== request.toolCallId) return { status: 'unavailable' }
  if (segment.status === 'pending' || segment.status === 'running') return { status: 'pending' }
  if (segment.result == null && !segment.image) return { status: 'unavailable' }
  const output = toolOutput(segment)
  const { purpose } = request
  if (purpose === 'full') return { status: 'ready', purpose, output }
  if (purpose === 'preview') {
    let text = segment.result?.slice(0, 8192) ?? ''
    while (encoder.encode(JSON.stringify(text)).length > previewBytes - 1024) text = text.slice(0, text.length / 2)
    if (/[\uD800-\uDBFF]$/.test(text)) text = text.slice(0, -1)
    const truncated = text.length !== segment.result?.length || !!segment.image
    return { status: 'ready', purpose, truncated, output: toolOutput({ ...segment, result: text, image: null }) }
  }
  const bytes = encoder.encode(JSON.stringify(output))
  const cursor = request.cursor ?? 0
  if (!Number.isSafeInteger(cursor) || cursor < 0 || cursor > bytes.length || (bytes[cursor] & 0xc0) === 0x80) {
    return { status: 'unavailable' }
  }
  let end = Math.min(bytes.length, cursor + rangeBytes)
  while (end > cursor && (bytes[end] & 0xc0) === 0x80) end--
  const text = new TextDecoder().decode(bytes.subarray(cursor, end))
  return { status: 'ready', purpose, text, ...(end < bytes.length && { nextCursor: end }) }
}

function lookup(topicId: string, messageId: string, callId: string) {
  return invoke<ToolSegment | null>('mcp_tool_result', { topicId, messageId, callId })
}

export function installCalls(
  bridge: Bridge,
  active: (topicId: string) => Message[],
  allowed: (topicId: string, name: string) => Promise<boolean>
) {
  bridge.rpc('ai.tool.respond_approval', async (input: AiToolApprovalRespondRequest) => {
    const { topicId, anchorId, approved, reason, updatedInput } = input
    const target = parseApprovalId(input.approvalId)
    if (!target || !topicId || (anchorId && target.messageId !== anchorId) || typeof approved !== 'boolean') {
      return { ok: false, reason: 'rejected' }
    }
    const { messageId, callId } = target
    const part = await lookup(topicId, messageId, callId)
    if (!part || part.call.id !== callId || part.approved != null || part.status !== 'pending') {
      return { ok: false, reason: 'undelivered' }
    }
    if (approved && !(await allowed(topicId, part.call.name))) {
      throw new IpcError('mcp.approval_revoked', '工具不可用，请拒绝本次调用或检查 MCP 设置。')
    }
    await invoke('approve', { messageId, callId, allow: approved, reason, updatedInput })
    return approved ? { ok: true } : { ok: true, approved: false }
  })
  bridge.rpc('ai.tool.get_result', async (input: AiToolResultRequest) => {
    const part = await lookup(input.topicId, input.messageId, input.toolCallId)
    return toolResult(part, input)
  })
  bridge.rpc('mcp.tool.abort_call', async ({ callId, scope }) => {
    if (!scope) return false
    const matches = active(scope).filter(
      (message) =>
        message.topicId === scope &&
        message.segments.some((part) => part.kind === 'tool' && part.status === 'running' && part.call.id === callId)
    )
    if (matches.length !== 1) return false
    await invoke('stop', { messageId: matches[0].id })
    return true
  })
  // Inline output images are already local. Keep remote links as links instead of contacting their hosts.
  bridge.rpc('tool_result.preview_image', ({ url }) =>
    /^data:image\/(?:png|jpeg|gif|webp);base64,[a-z0-9+/]+=*$/i.test(url) ? url : null
  )
}
