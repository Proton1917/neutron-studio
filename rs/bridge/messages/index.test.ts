// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, expect, test } from 'vitest'

import { getTextFromParts } from '@renderer/utils/message/partsHelpers'
import type { BranchMessagesResponse, Message } from '@shared/data/types/message'

import { createBridge } from '../runtime'
import { install } from './index'

const topicId = '047ec6d5-240a-4144-8f20-9851105e9089'
const questionId = '027ec6d5-240a-4144-8f20-9851105e9555'
const answerId = '007ec6d5-240a-4144-8f20-9851105e9333'
const date = '2026-01-01T00:00:00.000Z'
const createdAt = Date.parse(date)
const question = {
  topicId,
  id: questionId,
  role: 'user',
  createdAt,
  revision: 0,
  status: 'complete',
  parentId: null,
  attachments: [],
  segments: [{ kind: 'text', text: '矩形问题' }],
  roundUsage: [],
  usage: { input: 0, output: 0, cached: 0, reasoning: 0, cost: null }
}
const answer = {
  ...question,
  id: answerId,
  role: 'assistant',
  parentId: questionId,
  createdAt: createdAt + 1,
  segments: [{ kind: 'text', text: '7 个矩形' }]
}

afterEach(clearMocks)

async function connect(current = answer) {
  const { bridge } = createBridge()
  const writes: unknown[] = []
  mockIPC((command, args) => {
    if (command === 'library_index')
      return {
        records: {
          ['topic:' + topicId]: { createdAt: date, updatedAt: date },
          'topic:trash': { createdAt: date, updatedAt: date },
          'assistant:a': { updatedAt: date }
        },
        assistants: [{ id: 'a', name: '数学家', prompt: '', createdAt }],
        topics: [
          { id: topicId, title: '矩形覆盖', assistantId: 'a', updatedAt: createdAt, activeLeafId: answerId },
          { id: 'trash', title: '矩形旧题', assistantId: 'a', updatedAt: createdAt, archived: true }
        ]
      }
    if (command === 'library_search') {
      const { page } = args as { page: { limit: number; cursor?: string } }
      const hits = page.cursor === answerId ? [question] : [answer, question]
      return hits.slice(0, page.limit + 1).map((row) => ({
        ...row,
        messageId: row.id,
        snippet: row.segments[0].text
      }))
    }
    if (command === 'messages') return [question, answer]
    if (command === 'message_data') {
      const { request } = args as { request: Record<string, unknown> }
      if (request.kind === 'one') return current
      if (request.kind === 'path') return [question, answer]
      if (request.kind === 'page') {
        if (request.nodeId !== questionId || request.includeSiblings !== false) throw Error('消息预览分支错误')
        return { activeNodeId: answerId, items: [{ message: question, siblingsGroup: [] }] }
      }
      writes.push(request)
      return answer
    }
    throw Error('未预期的调用 ' + command)
  })
  install(bridge)
  const { dataApiService } = await import('@renderer/data/DataApiService')
  return { api: dataApiService, writes }
}

test('原版检索入口按消息时间分页、过滤回收站，预览和读取路径不会切换回答', async () => {
  const { api, writes } = await connect()
  const topic = await api.get('/search/entities', { query: { q: '矩形', types: ['topic'] } })
  expect(topic.groups[0].items.map((row) => row.title)).toEqual(['矩形覆盖'])
  const result = await api.get('/search/contents', { query: { q: '矩形', limitPerSource: 1 } })
  expect(result.groups[0].items[0].messageId).toBe(answerId)
  const next = await api.get('/search/contents', {
    query: { q: '矩形', cursors: { 'topic-message': result.groups[0].nextCursor } }
  })
  expect(next.groups[0].items.map((row) => row.messageId)).toEqual([questionId])
  const preview = (await api.get(`/topics/${topicId}/messages`, {
    query: { nodeId: questionId, includeSiblings: false }
  })) as BranchMessagesResponse
  expect(preview.activeNodeId).toBe(answerId)
  expect(preview.items[0].message.parentId).toBe(preview.rootId)
  const path = (await api.get(`/topics/${topicId}/path`, { query: { nodeId: questionId } })) as Message[]
  expect(path.map((r) => r.id)).toEqual([questionId, answerId])
  expect(writes).toEqual([])
})

test('旧版缺失附件显示在原消息中，编辑后仍是提示，不进入正文或压缩摘要', async () => {
  const text = '未能导入旧版附件：<图表>.pdf'
  const { api, writes } = await connect({ ...answer, segments: [...answer.segments, { kind: 'notice', text }] })
  const old = await api.get(`/messages/${answerId}`)
  const parts = old.data.parts ?? []
  expect(getTextFromParts(parts)).toBe('7 个矩形')
  const status = parts.find((part) => part.type === 'data-imported-status')
  if (!status) throw Error('未显示缺失的附件')
  expect(status.data.status).toBe(text)
  await api.patch(`/messages/${answerId}`, { body: { data: { parts: [{ type: 'text', text: '七个矩形' }, status] } } })
  expect(writes).toMatchObject([
    {
      input: {
        parts: [
          { kind: 'text', text: '七个矩形' },
          { kind: 'notice', text }
        ]
      }
    }
  ])
})

test('原版翻译保存只更新附加译文，不重写正文或附件', async () => {
  const { api, writes } = await connect()
  const original = await api.get(`/messages/${answerId}`)
  const translation = { type: 'data-translation' as const, data: { content: 'Seven rectangles', targetLanguage: 'en' } }
  await api.patch(`/messages/${answerId}`, { body: { data: { parts: [...(original.data.parts ?? []), translation] } } })
  expect(writes).toHaveLength(1)
  expect(writes[0]).toMatchObject({
    kind: 'update',
    id: answerId,
    input: { translations: [translation], expectedRevision: 0 }
  })
  expect((writes[0] as { input: { parts?: unknown } }).input.parts).toBeUndefined()
})

test('归档后重新使用同一关键词时，不把已关闭搜索面板的缓存显示成新结果', async () => {
  const { renderHook, waitFor } = await import('@testing-library/react')
  const { default: useSWR } = await import('swr')
  const { bridge, start } = createBridge()
  install(bridge)
  await start()
  const key = ['/search/contents', { q: '唯一偶素数' }]
  let records = ['原分支']
  const open = () => renderHook(() => useSWR(key, async () => records, { revalidateIfStale: false }))
  const first = open()
  await waitFor(() => expect(first.result.current.data).toEqual(['原分支']))
  first.unmount()
  records = []
  bridge.changed([{ endpoint: '/search/contents' }])
  const after = open()
  expect(after.result.current.data).not.toEqual(['原分支'])
  await waitFor(() => expect(after.result.current.data).toEqual([]))
  after.unmount()
})

test('临时回答结束时只刷新该会话，取消回执到达前即使面板已关闭也保持隔离', async () => {
  const { emit } = await import('@tauri-apps/api/event')
  const { temporary, isTemporary } = await import('../library/state')
  const { install: installStreams } = await import('../streams')
  const { bridge, start } = createBridge()
  mockIPC(
    (command) => {
      throw new Error(command)
    },
    { shouldMockEvents: true }
  )
  installStreams(bridge)
  await start()
  const endpoints: string[] = []
  const off = window.api.dataApi.onDataChanged((changes) => endpoints.push(...changes.map((change) => change.endpoint)))
  const frame = { ...answer, sequence: 1, model: null, attemptId: 'early-close', status: 'streaming' }
  temporary.set(topicId, { createdAt: date, updatedAt: date, orderKey: '', isNameManuallyEdited: false })
  await emit('answer', frame)
  temporary.delete(topicId)
  expect(isTemporary(topicId)).toBe(true)
  await emit('answer', { ...frame, status: 'stopped', revision: 1, sequence: 2 })
  expect(isTemporary(topicId)).toBe(false)
  expect(endpoints).toContain('/topics/:topicId/messages')
  for (const endpoint of ['/topics', '/topics/:id', '/search/contents', '/ai-usage-records']) {
    expect(endpoints).not.toContain(endpoint)
  }
  await emit('answer', { ...frame, id: 'saved', status: 'complete', topicId: 'persistent' })
  expect(endpoints).toContain('/topics')
  expect(endpoints).toContain('/search/contents')
  off()
})
