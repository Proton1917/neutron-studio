import { Channel, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import * as z from 'zod'

import type { EventPayload, InputFor } from '@shared/ipc/types'

import type { ModelConfig } from '../../src/types'
import type { Bridge } from '../contract'
import { activeMessages } from '../streams'
import { getToolInfo } from './approval'
import type { Catalog } from './catalog'

type Request = EventPayload<'mcp.interaction.requested'>
type Response = InputFor<'mcp.interaction.respond'>
const text = z.object({ type: z.literal('text'), text: z.string() })
const sampling = z.object({
  messages: z.array(z.object({ role: z.enum(['user', 'assistant']), content: z.union([text, z.array(text)]) })).min(1),
  systemPrompt: z.string().optional(),
  maxTokens: z.number().int().min(1),
  tools: z.never().optional(),
  includeContext: z.literal('none').optional()
})
const respond = (reply: Response) => invoke<boolean>('mcp_interaction_respond', reply)

async function modelFor(serverId: string) {
  const { topicId } = await invoke<{ topicId?: string }>('library_index', { selectionOnly: true })
  if (!topicId) return undefined
  const matches = activeMessages(topicId).filter((m) =>
    m.segments.some(
      (p) => p.kind === 'tool' && p.status === 'running' && getToolInfo(p.call.name)?.serverId === serverId
    )
  )
  if (matches.length === 1 && matches[0].model) return { topicId, model: matches[0].model, messageId: matches[0].id }
  return undefined
}

export function samplingInput(params: unknown, model: ModelConfig) {
  const query = sampling.parse(params)
  const turns = query.messages.map(({ role, content }) => ({
    role,
    text: Array.isArray(content) ? content.map((s) => s.text).join('') : content.text
  }))
  return {
    turns,
    system: query.systemPrompt ?? '',
    stream: false,
    model: { ...model, maxTokens: Math.min(query.maxTokens, model.maxTokens ?? 1024, 1024), tools: false, retries: 0 }
  }
}

type Sample = ReturnType<typeof samplingInput>
async function generate(requestId: string, input: Sample) {
  const answer = await new Promise<string>((resolve, reject) => {
    const events = new Channel<{ type: 'done' | 'error'; text: string; message: string }>((e) => {
      if (e.type === 'done') resolve(e.text)
      if (e.type === 'error') reject(new Error('采样请求未完成。'))
    })
    void invoke('utility_text', { input: { ...input, requestId }, events }).catch(reject)
  })
  return { role: 'assistant', model: input.model.model, content: { type: 'text', text: answer }, stopReason: 'endTurn' }
}

export function installInteractions(bridge: Bridge, catalog: Catalog) {
  const live = new Map<string, { request: Request; sample?: Sample; messageId?: string; busy?: boolean }>()
  bridge.ready(async () => {
    const end = await listen<{ requestId: string }>('mcp-interaction-ended', ({ payload }) => {
      const item = live.get(payload.requestId)
      live.delete(payload.requestId)
      if (item?.busy && item.sample) void invoke('utility_abort', { requestId: payload.requestId })
      bridge.emit('mcp.interaction.ended', payload)
    })
    const start = await listen<Request>('mcp-interaction-requested', async ({ payload }) => {
      const { requestId, serverId, kind } = payload
      live.set(requestId, { request: payload })
      try {
        catalog.active(serverId)
        if (kind === 'sampling') {
          const context = await modelFor(serverId)
          if (!context) throw new Error('没有可用的原始对话。')
          if (!live.has(requestId)) return
          const sample = samplingInput((payload.payload as { params: unknown }).params, context.model)
          payload.topicId = context.topicId
          payload.payload = {
            model: sample.model.name,
            endpoint: sample.model.endpoint,
            maxTokens: sample.model.maxTokens,
            system: sample.system,
            messages: sample.turns,
            notice: '确认后将向该模型发送以上内容，并将生成的文字交给服务，可能产生费用。'
          }
          live.set(requestId, { request: payload, sample, messageId: context.messageId })
        }
        if (kind === 'roots') payload.payload = { roots: [] }
        bridge.emit('mcp.interaction.requested', payload)
      } catch {
        live.delete(requestId)
        await respond({ requestId, decision: 'decline' })
      }
    })
    window.addEventListener(
      'pagehide',
      () => {
        end()
        start()
      },
      { once: true }
    )
  })
  bridge.rpc('mcp.interaction.respond', async (reply: Response) => {
    const { requestId, decision } = reply
    const item = live.get(requestId)
    if (!item || item.busy) return false
    item.busy = true
    try {
      if (decision === 'accept') {
        catalog.active(item.request.serverId)
        if (item.sample) {
          const context = await modelFor(item.request.serverId)
          if (!live.has(requestId) || context?.messageId !== item.messageId) throw new Error('原始请求已结束。')
          reply = { ...reply, value: await generate(requestId, item.sample) }
        }
      }
      return await respond(reply)
    } catch {
      return respond({ requestId, decision: 'cancel' })
    } finally {
      live.delete(requestId)
    }
  })
}
