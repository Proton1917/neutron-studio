// @vitest-environment jsdom
import type * as TauriCore from '@tauri-apps/api/core'
import { expect, it, vi } from 'vitest'

import { ipcApi } from '@renderer/ipc/ipcApi'
import { DEFAULT_ASSISTANT_SETTINGS } from '@shared/data/types/assistant'

import type { Message, ModelConfig } from '../../src/types'
import { createBridge } from '../runtime'
import { install as installStreams } from '../streams'
import { install } from './index'

const native = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }))
vi.mock('@tauri-apps/api/core', async (importActual) => ({
  ...(await importActual<typeof TauriCore>()),
  invoke: native.invoke
}))
vi.mock('@tauri-apps/api/event', () => ({ listen: native.listen }))

it('原版协作档位通过设置、模型解析、消息与流投影保持同一执行，停止不丢已提交内容', async () => {
  const modelId = 'openrouter::deepseek/deepseek-v4.1-flash-1214'
  const config: ModelConfig = {
    id: 'rs-provider/target/' + modelId,
    name: 'Flash 1214',
    model: 'deepseek/deepseek-v4.1-flash-1214',
    protocol: 'openRouter',
    endpoint: 'https://fixture.invalid/v1',
    maxTokens: 512,
    contextWindow: null,
    effort: null,
    provider: null,
    temperature: null,
    tools: true,
    vision: false,
    pdf: false,
    retries: 0,
    maxToolRounds: 12
  }
  const usage = { input: 0, output: 0, cached: 0, reasoning: 0, cost: null }
  const question: Message = {
    id: 'q',
    topicId: 'pro',
    parentId: null,
    role: 'user',
    createdAt: 1,
    revision: 1,
    sequence: 0,
    attemptId: '',
    model: null,
    groupId: null,
    attachments: [],
    segments: [{ kind: 'text', text: '每个素数都是奇数吗？' }],
    status: 'complete',
    error: null,
    finishReason: null,
    usage,
    roundUsage: [],
    remainingRounds: 0,
    pro: null
  }
  const answer: Message = {
    ...question,
    id: 'a',
    parentId: 'q',
    role: 'assistant',
    model: config,
    status: 'streaming',
    attemptId: 'attempt',
    segments: [{ kind: 'text', text: '并非' }],
    pro: { routes: [] }
  }
  let rows: Message[] = []
  let answerEvent: (event: { payload: Message }) => void
  native.listen.mockImplementation(async (name, handler) => {
    if (name === 'answer') answerEvent = handler
  })
  native.invoke.mockImplementation(async (command, args) => {
    switch (command) {
      case 'get_settings':
        return { models: [config], defaultModel: config.id, proxy: '' }
      case 'library_index':
        return {
          assistants: [{ id: 'math', name: '数学家', prompt: '核验', createdAt: 1 }],
          topics: [{ id: 'pro', title: '素数', assistantId: 'math', activeLeafId: rows.at(-1)?.id, updatedAt: 1 }]
        }
      case 'read_records':
        if (args.scope === 'library')
          return {
            'topic:pro': { modelId, updatedAt: new Date(1).toISOString() },
            'assistant:math': { settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [], modelId }
          }
        if (args.scope === 'providers')
          return {
            models: { [modelId]: { proModeHarness: true } },
            providers: { openrouter: { id: 'openrouter', apiKeys: [] } },
            order: []
          }
        throw new Error(args.scope)
      case 'chat_send':
        expect(args.input).toMatchObject({
          topicId: 'pro',
          pro: true,
          proSummaryModel: { id: config.id, model: config.model, effort: 'none', retries: 0 },
          system: '核验',
          text: '每个素数都是奇数吗？',
          toolNames: [],
          models: [{ id: config.id, model: config.model, effort: 'max', maxTokens: 512 }]
        })
        rows = [question, answer]
        return { questionId: 'q', answerIds: ['a'], rows }
      case 'messages':
        return args.activeOnly ? rows.filter((row) => row.status === 'streaming') : rows
      case 'message_data':
        return rows.find((row) => row.id === args.request.id)
      case 'stop':
        expect(args.messageId).toBe('a')
        rows = [question, { ...answer, status: 'stopped', sequence: 1, revision: 2 }]
        answerEvent({ payload: rows[1] })
        return
      default:
        throw new Error(command)
    }
  })
  const { bridge, start } = createBridge()
  installStreams(bridge)
  install(bridge)
  await start()
  const target = { kind: 'topic' as const, topicId: 'pro' }
  const subscriptionId = crypto.randomUUID()
  await ipcApi.request('ai.projection.attach', { target, subscriptionId })
  const ack = await ipcApi.request('ai.stream.open', {
    trigger: 'submit-message',
    topicId: 'pro',
    proModeModelId: modelId,
    mentionedModelIds: [modelId],
    userMessageParts: [{ type: 'text', text: '每个素数都是奇数吗？' }]
  })
  expect(ack).toMatchObject({
    mode: 'started',
    reservedMessages: [{ id: 'q' }, { id: 'a', metadata: { modelId, proMode: true, status: 'pending' } }],
    activeExecutions: [{ executionId: modelId, anchorMessageId: 'a' }]
  })
  const terminal = vi.fn()
  const off = ipcApi.on('ai.stream.done', terminal)
  await ipcApi.request('ai.stream.abort', { topicId: 'pro' })
  expect(terminal.mock.calls[0][0]).toMatchObject({
    anchorMessageId: 'a',
    executionId: modelId,
    status: 'paused',
    isTopicDone: true,
    attemptId: ack.mode !== 'blocked' && ack.activeExecutions?.[0].attemptId
  })
  const view = await ipcApi.request('ai.projection.attach', { target, subscriptionId })
  expect(view?.messages[0]).toMatchObject({
    id: 'a',
    metadata: { status: 'paused' },
    parts: expect.arrayContaining([expect.objectContaining({ type: 'text', text: '并非' })])
  })
  off()
  await ipcApi.request('ai.projection.detach', { target, subscriptionId })
})
