// @vitest-environment jsdom
import { emit } from '@tauri-apps/api/event'
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterAll, beforeAll, expect, it, vi } from 'vitest'

import { ipcApi } from '@renderer/ipc/ipcApi'
import { MessageProjectionService } from '@renderer/services/aiTransport/MessageProjectionService'
import type { MessageProjectionView, TopicProjectionState } from '@shared/ai/messageProjection'

import type { AnswerFrame } from '../../src/answerFeed'
import type { Message, ModelConfig } from '../../src/types'
import { installCache } from '../preferences/cache'
import { createBridge } from '../runtime'
import { activeExecutions, activeMessages, install, refreshProjection } from './index'

const baseline = new Map<string, Message[] | Promise<Message[]>>()
const committed = new Map<string, Message>()
const reads: string[] = []
const resync: string[] = []
const model: ModelConfig = {
  id: 'deepseek',
  name: 'DeepSeek Flash',
  model: 'deepseek-flash',
  protocol: 'deepSeek',
  endpoint: 'http://127.0.0.1',
  maxTokens: null,
  temperature: null,
  contextWindow: null,
  effort: 'high',
  provider: null,
  vision: true,
  pdf: false,
  tools: true,
  maxToolRounds: 5,
  retries: 0
}

function row(topicId: string, id: string, extra: Partial<Message> = {}): Message {
  return {
    id,
    topicId,
    parentId: 'question',
    role: 'assistant',
    createdAt: 1700000000000,
    revision: 1,
    sequence: 3,
    status: 'streaming',
    attemptId: 'first',
    groupId: null,
    model,
    segments: [{ kind: 'text', text: '解' }],
    attachments: [],
    remainingRounds: 5,
    usage: { input: 0, output: 0, reasoning: 0, cached: 0, cost: null },
    roundUsage: [],
    pro: null,
    error: null,
    finishReason: null,
    ...extra
  }
}

const send = (frame: AnswerFrame) => emit('answer', frame)
const target = (topicId: string) => ({ kind: 'topic' as const, topicId })
const attach = (topicId: string, subscriptionId: string) =>
  ipcApi.request('ai.projection.attach', { target: target(topicId), subscriptionId }) as Promise<
    MessageProjectionView<TopicProjectionState>
  >
const detach = (topicId: string, subscriptionId: string) =>
  ipcApi.request('ai.projection.detach', { target: target(topicId), subscriptionId })

beforeAll(async () => {
  mockIPC(
    (cmd, args) => {
      const { topicId, messageId } = args as { topicId: string; messageId: string }
      switch (cmd) {
        case 'messages':
          expect(args).toMatchObject({ activeOnly: true })
          reads.push(topicId)
          return baseline.get(topicId) ?? []
        case 'message_data': {
          const { request } = args as { request: { id: string; kind: string } }
          expect(request.kind).toBe('one')
          return committed.get(request.id)
        }
        case 'resync_answer':
          resync.push(messageId)
          return
        case 'library_index':
          return {
            assistants: [{ id: 'math', name: '数学家', prompt: '', createdAt: 1700000000000 }],
            topics: [...baseline.keys()].map((id) => ({
              id,
              assistantId: 'math',
              updatedAt: 1700000000000,
              title: '矩形',
              archived: false
            }))
          }
        case 'read_records':
          return {}
        case 'library_change':
          return
        default:
          throw new Error(cmd)
      }
    },
    { shouldMockEvents: true }
  )
  const { bridge, start } = createBridge()
  installCache(bridge)
  install(bridge)
  await start()
})
afterAll(() => {
  window.dispatchEvent(new Event('pagehide'))
  clearMocks()
})

it('keeps terminal frames delivered during attach, including a fast response absent from the DB snapshot', async () => {
  const topicId = 'fast'
  let resolve!: (rows: Message[]) => void
  baseline.set(
    topicId,
    new Promise((r) => {
      resolve = r
    })
  )
  const first = attach(topicId, 'first')
  const end = row(topicId, 'result', { status: 'complete', revision: 2, sequence: 4, finishReason: 'stop' })
  await send(end)
  resolve([])
  const view = await first
  expect(view.executions).toMatchObject([{ status: 'done', messageId: 'result', savedMessageId: 'result' }])
  expect(view.messages[0].metadata?.messageSnapshot?.name).toBe('数学家')
  expect(activeExecutions(topicId)).toEqual([])
  await detach(topicId, 'first')
})

it('hydrates only active replies, rejects stale snapshots, and never joins across a dropped frame', async () => {
  const topicId = 'partial'
  const answer = row(topicId, 'partial-id')
  baseline.set(topicId, [row(topicId, 'history', { status: 'complete' }), answer])
  const initial = await attach(topicId, 'one')
  expect(initial.messages.map((m) => m.id)).toEqual([answer.id])
  const tail = { id: answer.id, topicId, attemptId: 'first', revision: 1, previous: 3, sequence: 5, delta: '答' }
  await send(tail)
  await send(tail)
  await send({ ...tail, previous: 7, sequence: 8, delta: '错误' })
  expect(resync).toContain(answer.id)
  await detach(topicId, 'one')
  const next = await attach(topicId, 'two')
  expect(next.messages[0].parts.at(-1)).toMatchObject({ text: '解答' })
  await send({ ...answer, revision: 3, sequence: 12, status: 'stopped' })
  await refreshProjection(topicId)
  expect(activeMessages(topicId)).toEqual([])
  await detach(topicId, 'two')
})

it('delivers long append streams to the original part reader without rebuilding the message list', async () => {
  const id = 'long-id'
  const topicId = 'long'
  const answer = row(topicId, id)
  baseline.set(topicId, [answer])
  const store = new MessageProjectionService()
  const key = target(topicId)
  const structure = vi.fn()
  const off = store.subscribe(key, structure)
  await vi.waitFor(() => expect(store.getSnapshot(key).view?.messages.length).toBe(1))
  const view = store.getSnapshot(key).view!
  const partId = view.messages[0].partIds!.at(-1)!
  const reader = store.partsFor(key)
  const before = reads.length
  structure.mockClear()
  const delta = '中文 🌏 $5!=120$ '.repeat(32)
  for (let previous = 3; previous < 203; previous++) {
    await send({ id, topicId, attemptId: 'first', revision: 1, previous, sequence: previous + 1, delta })
  }
  expect(reader.read(partId)).toMatchObject({ type: 'text', text: '解' + delta.repeat(200) })
  expect(store.getSnapshot(key).view).toBe(view)
  expect(structure).not.toHaveBeenCalled()
  expect(reads.length).toBe(before)
  off()
  await send({ ...answer, status: 'complete', revision: 2, sequence: 205 })
  expect(store.getSnapshot(key).view).toBeNull()
})

it('removes only the detached subscription when a newer mount wins the SQL race', async () => {
  const id = 'remount'
  const changes: string[] = []
  const off = ipcApi.on('ai.projection.changed', (e) => changes.push(e.subscriptionId))
  let resolve!: (rows: Message[]) => void
  baseline.set(
    id,
    new Promise((r) => {
      resolve = r
    })
  )
  const old = attach(id, 'old')
  await detach(id, 'old')
  const current = row(id, 'current')
  baseline.set(id, [current])
  await attach(id, 'live')
  resolve([row(id, 'stale')])
  await old
  await send({ ...current, sequence: 4, status: 'complete' })
  expect(changes).toEqual(['live'])
  expect(activeMessages(id)).toEqual([])
  await refreshProjection(id, ['current'])
  expect(changes).toEqual(['live', 'live'])
  expect(activeMessages(id)).toEqual([])
  off()
  await detach(id, 'live')
})

it('keeps one execution per reply through a tool round, single-stop, completion and resume', async () => {
  const topicId = 'parallel'
  const left = row(topicId, 'left')
  const right = row(topicId, 'right', { model: { ...model, id: 'grok', protocol: 'xai', model: 'grok-4.7' } })
  baseline.set(topicId, [left, right])
  await attach(topicId, 'parallel-view')
  const [a, b] = activeExecutions(topicId)
  expect(a.executionId).toBe('deepseek::deepseek-flash')
  expect(b.executionId).toBe('grok::grok-4.7')
  expect(b.attemptId).toBeGreaterThan(a.attemptId)
  const done = vi.fn()
  const offDone = ipcApi.on('ai.stream.done', done)
  const changes = vi.fn()
  const offData = window.api.dataApi.onDataChanged(changes)
  const status = async () => (await window.api.cache.getAllShared())['topic.stream.statuses.parallel']?.value
  await send({
    ...right,
    status: 'approval',
    revision: 2,
    segments: [
      {
        kind: 'tool',
        call: { name: 'python_execute', id: 'python', arguments: { code: 'print(7)' } },
        status: 'pending',
        approved: null,
        result: null,
        progress: null,
        image: null
      }
    ]
  })
  expect(await status()).toMatchObject({
    status: 'awaiting-approval',
    activeExecutions: [a, b],
    awaitingApprovalAnchors: [b]
  })
  await send({ ...left, status: 'stopped', revision: 2 })
  expect(done.mock.calls[0][0]).toMatchObject({ ...a, isTopicDone: false, status: 'paused' })
  expect(activeExecutions(topicId)).toEqual([b])
  const next = { ...right, attemptId: 'after-tool', revision: 3 }
  await send(next)
  expect(await status()).toMatchObject({ status: 'streaming', activeExecutions: [b], awaitingApprovalAnchors: [] })
  await send({ ...next, status: 'complete', revision: 4 })
  expect(done.mock.calls[1][0]).toMatchObject({ ...b, isTopicDone: true, status: 'success' })
  expect(changes.mock.calls.map(([effects]) => effects[0].entityIds)).toEqual([['left'], ['right']])
  expect(await status()).toMatchObject({ status: 'aborted', activeExecutions: [] })
  await send({ ...left, attemptId: 'manual', revision: 3 })
  expect(activeExecutions(topicId)[0].attemptId).toBeGreaterThan(b.attemptId)
  await send({ ...left, attemptId: 'manual', revision: 4, status: 'complete' })
  expect(await status()).toMatchObject({ status: 'done', lastCompletedAt: expect.any(Number) })
  offDone()
  offData()
  await detach(topicId, 'parallel-view')
})

it('recovers a lost terminal event after switching topics without replaying it twice', async () => {
  const id = 'missed-terminal'
  const partial = row(id, 'cancelled')
  baseline.set(id, [partial])
  await attach(id, 'before')
  await detach(id, 'before')
  const saved = { ...partial, revision: 2, sequence: 6, status: 'error' as const, error: '连接中断' }
  committed.set(partial.id, saved)
  baseline.set(id, [])
  const terminal = vi.fn()
  const off = ipcApi.on('ai.stream.error', terminal)
  const view = await attach(id, 'after')
  expect(view.executions[0]).toMatchObject({ status: 'error', savedMessageId: partial.id })
  expect(view.messages[0].parts.at(-1)).toMatchObject({ type: 'data-error', data: { message: '连接中断' } })
  await send(saved)
  expect(terminal).toHaveBeenCalledTimes(1)
  expect(activeMessages(id)).toEqual([])
  off()
  await detach(id, 'after')
})

it('adopts a persisted reply group without rolling back a newer text frame', async () => {
  const t = 'group'
  const a = row(t, 'first')
  baseline.set(t, [a])
  await attach(t, 'group-view')
  await send({ ...a, sequence: 5, segments: [{ kind: 'text', text: '新' }] })
  const groupId = '02350000-0000-4000-8000-000000000077'
  baseline.set(t, [{ ...a, groupId }])
  await refreshProjection(t)
  await send({ ...a, sequence: 6, segments: [{ kind: 'text', text: '新一轮' }] })
  expect(activeMessages(t)[0]).toMatchObject({ groupId, segments: [{ text: '新一轮' }] })
  await send({ ...a, sequence: 7, status: 'complete' })
  await detach(t, 'group-view')
})
