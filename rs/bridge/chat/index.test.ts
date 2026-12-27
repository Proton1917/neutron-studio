import { beforeEach, expect, it, vi } from 'vitest'

import { ipcApi } from '@renderer/ipc/ipcApi'
import { aiRequestSchemas } from '@shared/ipc/schemas/ai'

import { lookup, stage } from '../files/registry'
import { createBridge } from '../runtime'
import { install } from './index'

const fixture = vi.hoisted(() => ({
  invoke: vi.fn(),
  resolve: vi.fn(),
  active: [] as string[],
  temporary: false,
  items: new Map<string, object>(),
  abortTranslation: vi.fn()
}))

vi.mock('@tauri-apps/api/core', () => ({ invoke: fixture.invoke }))
vi.mock('../model', () => ({ resolveModels: fixture.resolve }))
vi.mock('../providers', () => ({ getModelConfig: async () => ({ id: 'native-1' }) }))
vi.mock('../utility', () => ({ abortTranslation: fixture.abortTranslation }))
vi.mock('../preferences', () => ({ getPreference: () => 10 }))
vi.mock('../mcp', () => ({ selectedTools: async () => ['python_execute'] }))
vi.mock('../library', () => ({
  getTopicContext: async () => ({
    topic: { assistantId: 'math', modelId: 'local::flash' },
    assistant: { id: 'math', prompt: '核对计算', settings: { contextSettings: { maxMessages: 4 } } }
  }),
  isTemporary: () => fixture.temporary
}))
vi.mock('../messages', () => ({
  getMessage: async (id: string) => fixture.items.get(id),
  messagesChanged: (bridge: { changed: (ids: string[]) => void }, _topic: string, ids: string[]) => bridge.changed(ids)
}))
vi.mock('../streams', () => ({
  activeMessages: () => fixture.active.map((id) => ({ id })),
  activeExecutions: () =>
    fixture.active.map((id, i) => ({
      executionId: 'local::' + id,
      anchorMessageId: id,
      attemptId: i + 1
    })),
  receiveReservations: () => {},
  refreshProjection: async () => {}
}))

const submit = {
  trigger: 'submit-message' as const,
  topicId: 'topic',
  targetMode: 'active-path' as const,
  userMessageParts: [{ type: 'text' as const, text: '2 是奇数吗？' }]
}
const retry = {
  trigger: 'regenerate-message' as const,
  topicId: 'topic',
  parentAnchorId: 'question',
  mentionedModelIds: ['local::flash' as const]
}
const row = (id: string, role: string, parentId: string, text: string) => ({
  id,
  topicId: 'topic',
  role,
  parentId,
  modelId: 'local::flash',
  status: role === 'user' ? 'success' : 'pending',
  data: { parts: text ? [{ type: 'text', text }] : [] }
})

function reservation(answerIds: string[]) {
  const rows = ['question', ...answerIds].map((id) => ({
    id,
    role: id === 'question' ? 'user' : 'assistant',
    parentId: id === 'question' ? null : 'question',
    topicId: 'topic',
    status: id === 'question' ? 'complete' : 'streaming',
    revision: 0,
    sequence: 0,
    createdAt: 1,
    attemptId: 'attempt',
    attachments: [],
    segments: [],
    roundUsage: [],
    remainingRounds: 2,
    usage: { input: 0, output: 0, cached: 0, reasoning: 0, cost: null },
    pro: null
  }))
  return { questionId: 'question', answerIds, rows }
}

beforeEach(() => {
  vi.resetAllMocks()
  vi.stubGlobal('window', {})
  fixture.temporary = false
  fixture.active = []
  fixture.items.clear()
  fixture.items.set('question', row('question', 'user', 'topic', '2 是奇数吗？'))
  fixture.items.set('slow', row('slow', 'assistant', 'question', '2 是'))
  fixture.items.set('fast', row('fast', 'assistant', 'question', ''))
  fixture.resolve.mockResolvedValue({ models: [{ id: 'native-1', tools: true }], pro: false })
  fixture.invoke.mockImplementation(async (command, args) => {
    switch (command) {
      case 'chat_send':
        return reservation(['slow'])
      case 'resume':
        fixture.active = [args.messageId]
        return
      case 'stop':
        fixture.active = fixture.active.filter((id) => id !== args.messageId)
        return
      case 'estimate_context':
        return 71
      default:
        throw new Error(command)
    }
  })
  install(createBridge().bridge)
})

it('首问标题按原文归一空白、清理 Markdown 并避免截断 emoji，发送正文不变', async () => {
  const text = '  **首问**  \n"内容" ' + '甲'.repeat(37) + '😀结尾'
  await ipcApi.request('ai.stream.open', { ...submit, userMessageParts: [{ type: 'text', text }] })
  expect(fixture.invoke.mock.calls[0][1].input).toMatchObject({ text, initialTitle: '首问  内容  ' + '甲'.repeat(37) })
})

it('受理两路后，生成期间的单停只影响该回答，输入框停止则作用于整题', async () => {
  fixture.resolve.mockResolvedValue({ models: [{ id: 'native-1', tools: true }, { id: 'native-2' }], pro: false })
  fixture.invoke.mockImplementationOnce(async () => {
    fixture.active = ['slow', 'fast']
    return reservation(fixture.active)
  })
  const open = ipcApi.request('ai.stream.open', { ...submit, mentionedModelIds: ['local::slow', 'local::fast'] })
  const stop = ipcApi.request(
    'ai.stream.abort',
    aiRequestSchemas['ai.stream.abort'].input.parse({ topicId: 'topic', messageId: 'slow' })
  )
  await expect(open).resolves.toMatchObject({
    mode: 'started',
    reservedMessages: [{ id: 'question' }, { id: 'slow' }, { id: 'fast' }],
    activeExecutions: [{ anchorMessageId: 'slow' }, { anchorMessageId: 'fast' }]
  })
  await stop
  expect(fixture.active).toEqual(['fast'])
  expect(fixture.invoke.mock.calls[0][1].input).toMatchObject({
    text: '2 是奇数吗？',
    maxMessages: 4,
    system: '核对计算',
    toolNames: ['python_execute'],
    models: [{ id: 'native-1' }, { id: 'native-2' }],
    pro: false
  })
  await ipcApi.request('ai.stream.abort', { topicId: 'topic' })
  expect(fixture.active).toEqual([])
})

it('继续复用原模型和正文，不依赖当前模型目录，错误的父消息不会触发请求', async () => {
  fixture.resolve.mockRejectedValue(new Error('当前模型已删除'))
  await expect(
    ipcApi.request('ai.stream.open', { ...retry, parentAnchorId: 'different', retryMessageId: 'slow' })
  ).rejects.toThrow('原回答或模型已变化')
  await expect(ipcApi.request('ai.stream.open', { ...retry, retryMessageId: 'slow' })).resolves.toMatchObject({
    preserveActiveNode: true,
    reservedMessages: [{ id: 'slow', parts: [{ text: '2 是' }] }]
  })
  expect(fixture.invoke.mock.calls).toEqual([['resume', { messageId: 'slow' }]])
})

it('普通重生成从已有问题开新分支，只有正在运行的并排回答允许追加', async () => {
  const req = { ...retry, appendToLiveGroupMessageId: 'fast' }
  await expect(ipcApi.request('ai.stream.open', req)).resolves.toMatchObject({ preserveActiveNode: false })
  const idle = fixture.invoke.mock.calls[0][1].input
  expect(idle.questionId).toBe('question')
  expect(idle.appendToLiveGroupMessageId).toBeUndefined()
  fixture.active = ['fast']
  await expect(ipcApi.request('ai.stream.open', req)).resolves.toMatchObject({ preserveActiveNode: true })
  expect(fixture.invoke.mock.calls[1][1].input.appendToLiveGroupMessageId).toBe('fast')
})

it('只在提交成功后释放草稿附件，协作模型不使用外部工具', async () => {
  const draft = stage(new File(['2,3,5,7'], '素数.txt', { type: 'text/plain' }))
  const request = {
    ...submit,
    proModeModelId: 'local::flash' as const,
    userMessageParts: [
      ...submit.userMessageParts,
      {
        type: 'file' as const,
        url: draft.path,
        mediaType: draft.mime,
        providerMetadata: { cherry: { fileEntryId: draft.id } }
      }
    ]
  }
  fixture.resolve.mockResolvedValue({ models: [{ id: 'native-1', tools: true }], pro: true })
  fixture.invoke.mockRejectedValueOnce(new Error('分支已变更'))
  await expect(ipcApi.request('ai.stream.open', request)).rejects.toThrow('分支已变更')
  expect(lookup(draft.path)).toBeDefined()
  await ipcApi.request('ai.stream.open', request)
  expect(fixture.invoke.mock.calls[1][1].input).toMatchObject({
    pro: true,
    toolNames: [],
    attachments: [{ name: '素数.txt', mime: 'text/plain', data: '2,3,5,7' }]
  })
  expect(lookup(draft.path)).toBeUndefined()
})

it('生成中插队只提交用户行，切分支时不会误插队', async () => {
  fixture.active = ['slow']
  const req = { ...submit, parentAnchorId: 'slow' }
  await expect(ipcApi.request('ai.stream.open', { ...req, targetMode: 'reserved-branch' })).rejects.toThrow(
    '当前回答完成'
  )
  const fork = aiRequestSchemas['ai.stream.open'].input.parse({ ...req, forkSourceId: 'question' })
  await expect(ipcApi.request('ai.stream.open', fork)).rejects.toThrow('当前回答完成')
  fixture.invoke.mockResolvedValueOnce(reservation([]))
  await expect(ipcApi.request('ai.stream.open', req)).resolves.toMatchObject({
    mode: 'injected',
    reservedMessages: [{ id: 'question' }]
  })
  expect(fixture.invoke.mock.calls[0][1].input).toMatchObject({ steer: true, parentAnchorId: 'slow' })
})

it('临时话题不查持久上下文，普通话题使用与发送一致的窗口设置', async () => {
  const req = { topicId: 'topic', anchorId: 'slow', modelId: 'local::flash' as const, fillsAnchor: true }
  fixture.temporary = true
  await expect(ipcApi.request('ai.topic.estimate_context', req)).resolves.toBeNull()
  fixture.temporary = false
  await expect(ipcApi.request('ai.topic.estimate_context', req)).resolves.toBe(71)
  expect(fixture.invoke.mock.calls).toEqual([['estimate_context', { ...req, maxMessages: 4, modelId: 'native-1' }]])
})
