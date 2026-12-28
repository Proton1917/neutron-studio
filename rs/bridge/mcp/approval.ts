import type { Message, Segment } from '../../src/types'
import type { Bridge } from '../contract'

export type ToolSegment = Extract<Segment, { kind: 'tool' }>
export type ToolInfo = {
  serverId: string
  serverName: string
  name: string
  description: string
  resourceUri?: string
  serverKey?: string
}

const tools = new Map<string, ToolInfo>()

export function replaceToolInfo(entries: Iterable<[string, ToolInfo]>) {
  tools.clear()
  for (const [alias, info] of entries) tools.set(alias, info)
}

export function getToolInfo(alias: string): ToolInfo | undefined {
  return tools.get(alias)
}

export function emitToolProgress(bridge: Bridge, message: Pick<Message, 'segments'>) {
  for (const segment of message.segments) {
    if (segment.kind !== 'tool' || segment.status !== 'running' || !segment.progress) continue
    const fraction = /^(\d+(?:\.\d+)?)\/(\d+(?:\.\d+)?)(?:\s|$)/.exec(segment.progress)
    if (fraction && Number(fraction[2]) > 0) {
      const progress = Math.min(1, Number(fraction[1]) / Number(fraction[2]))
      bridge.emit('mcp.tool.call_progress', { callId: segment.call.id, progress })
    }
  }
}

// A provider may reuse the same tool-call ID across parallel answers.
export function approvalId(messageId: string, callId: string): string {
  return `rs:${encodeURIComponent(messageId)}:${encodeURIComponent(callId)}`
}

export function parseApprovalId(id: string) {
  const match = /^rs:([^:]+):([^:]+)$/.exec(id)
  if (!match) return null
  try {
    return { messageId: decodeURIComponent(match[1]), callId: decodeURIComponent(match[2]) }
  } catch {
    return null
  }
}

export function toolOutput(segment: ToolSegment) {
  const source = getToolInfo(segment.call.name)
  const app =
    source?.resourceUri && source.serverKey && segment.status === 'success' && segment.approved
      ? {
          serverId: source.serverId,
          toolName: source.name,
          serverKey: source.serverKey,
          resourceUri: source.resourceUri
        }
      : undefined
  const image = segment.image?.match(/^data:(image\/(?:png|jpeg|gif|webp));base64,(.+)$/i)
  return {
    ...(app && { metadata: { type: 'mcp' as const, app, appInput: segment.call.arguments } }),
    isError: segment.status !== 'success',
    content: [
      { type: 'text' as const, text: segment.result ?? '' },
      ...(image ? [{ type: 'image' as const, mimeType: image[1], data: image[2] }] : [])
    ]
  }
}
