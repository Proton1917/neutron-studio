// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, expect, it } from 'vitest'

import { getTopic, getTopicContext, snapshot, temporary } from './state'
const stamp = '2026-12-24T00:00:00.000Z'

afterEach(clearMocks)

it('旧 RS 资料只在首次补齐模型，新建后保留话题自己的模型和用户显式清空的选择', async () => {
  const now = Date.parse('2026-12-12T12:00:00.000Z')
  const records: Record<string, unknown> = {
    'topic:attachment': { modelId: 'openai::gpt-6.3-astra', isNameManuallyEdited: true, orderKey: 'a0' },
    'topic:cleared': { orderKey: 'a1', updatedAt: new Date(now).toISOString() }
  }
  const writes: string[][] = []
  mockIPC((command, payload) => {
    if (command === 'library_index')
      return {
        records: { ...records },
        assistants: [{ id: 'default', name: '数学家', prompt: '仅本地使用', createdAt: now }],
        topics: ['math', 'attachment', 'cleared'].map((id) => ({
          id,
          title: '正文',
          assistantId: 'default',
          archived: false,
          activeLeafId: null,
          updatedAt: now
        }))
      }
    if (command === 'library_change') {
      const { change } = payload as { change: { patch: { updates: Record<string, unknown> } } }
      Object.assign(records, change.patch.updates)
      writes.push(Object.keys(change.patch.updates))
      return
    }
    throw new Error(command)
  })
  const db = await snapshot('openrouter::deepseek/flash')
  expect(db.assistants[0].modelId).toBe('openrouter::deepseek/flash')
  expect(db.topics.map((t) => t.modelId)).toEqual(['openrouter::deepseek/flash', 'openai::gpt-6.3-astra', undefined])
  expect(db.topics[0].orderKey < 'a0').toBe(true)
  const reopened = await snapshot('xai::grok')
  expect(reopened.topics[0].modelId).toBe('openrouter::deepseek/flash')
  expect(writes).toEqual([['assistant:default', 'topic:math']])
  expect(records['assistant:default']).not.toHaveProperty('prompt')
  expect(records['topic:math']).not.toHaveProperty('name')
})

it('相同目录版本复用列表，未提交的排序和助手设置不会污染下一次读取', async () => {
  const revisions: (number | undefined)[] = []
  let revision = 700
  mockIPC((cmd, input) => {
    if (cmd !== 'library_index') throw new Error('列表不应单独请求所有元数据')
    const prior = (input as { revision?: number }).revision
    revisions.push(prior)
    if (prior === revision) return { revision, unchanged: true, assistants: [], topics: [] }
    return {
      revision,
      assistants: [{ id: 'a', name: '数学家', prompt: '', createdAt: 5 }],
      topics: [
        { id: 't', assistantId: 'a', title: revision === 700 ? '原名称' : '改名后', updatedAt: 5, activeLeafId: null }
      ],
      records: { 'assistant:a': { emoji: '📐', modelId: 'openrouter::deepseek/flash' } }
    }
  })
  const first = await snapshot()
  expect(first.assistants[0].settings.enableWebSearch).toBe(false)
  first.assistants[0].settings.enableWebSearch = true
  first.topics[0].name = '草稿'
  first.topics.length = 0
  const next = await snapshot()
  expect(next.assistants[0].settings.enableWebSearch).toBe(false)
  expect(next.topics[0].name).toBe('原名称')
  revision++
  expect((await snapshot()).topics[0].name).toBe('改名后')
  expect(revisions.slice(1)).toEqual([700, 700])
})

it('同一轮读取同一话题只查一次，切换分支、归档和临时会话单独读取', async () => {
  let activeLeafId = 'answer-one'
  let archived = false
  const requests: unknown[] = []
  mockIPC((cmd, args) => {
    if (cmd === 'temporary_topic')
      return { id: 'temp', assistantId: 'a', title: '临时话题', updatedAt: 1, activeLeafId: 'ephemeral' }
    if (cmd !== 'library_index') throw new Error(cmd)
    requests.push(args)
    return {
      assistants: [{ id: 'a', name: '数学家', prompt: '', createdAt: 1 }],
      topics: [{ id: 't', assistantId: 'a', title: '矩形问题', activeLeafId, archived, updatedAt: 1 }],
      records: { 'assistant:a': { settings: { temperature: 0.5 } } }
    }
  })
  const [first, author] = await Promise.all([getTopic('t'), getTopicContext('t')])
  expect(requests).toEqual([{ topicId: 't' }])
  expect(first.activeNodeId).toBe('answer-one')
  expect(author.assistant?.settings).toMatchObject({ temperature: 0.5, enableWebSearch: false })
  activeLeafId = 'answer-two'
  expect((await getTopic('t')).activeNodeId).toBe('answer-two')
  archived = true
  await expect(getTopicContext('t')).rejects.toMatchObject({ status: 404 })
  temporary.set('temp', { createdAt: stamp, updatedAt: stamp, isNameManuallyEdited: false, orderKey: '' })
  try {
    expect((await getTopicContext('temp')).topic.activeNodeId).toBe('ephemeral')
    expect(requests.at(-1)).toEqual({ assistantId: 'a' })
  } finally {
    temporary.delete('temp')
  }
})

it('同一版本的单话题写入更新列表，并发插入后使用新快照', async () => {
  const { readCatalog, save } = await import('./state')
  const initial = { id: 't', assistantId: 'a', title: '未归档', updatedAt: 1, activeLeafId: 'reply', archived: false }
  const meta = { createdAt: stamp, updatedAt: stamp, isNameManuallyEdited: true, orderKey: 'a0' }
  let clock = 112
  let archived = false
  let concurrent = false
  let full = 0
  mockIPC((cmd, value) => {
    const args = value as { revision?: number; change: { patch: { edits: { archived: boolean }[] } } }
    if (cmd === 'library_index') {
      if (clock === args.revision) return { revision: clock, unchanged: true, topics: [], assistants: [] }
      full++
      return {
        revision: clock,
        assistants: [],
        topics: [{ ...initial, archived }, ...(concurrent ? [{ ...initial, id: 't2' }] : [])],
        records: { 'topic:t': meta, 'topic:t2': { ...meta, orderKey: 'a1' } }
      }
    }
    if (cmd === 'library_change') {
      const known = clock === args.revision
      archived = args.change.patch.edits[0].archived
      clock++
      return known ? [clock, { ...initial, archived }] : null
    }
    throw new Error(cmd)
  })
  const old = await readCatalog('openrouter::flash')
  await save({
    edits: [{ op: 'setArchived', id: 't', archived: true }],
    updates: { 'topic:t': { ...meta, deletedAt: stamp } }
  })
  expect((await readCatalog()).topics[0].deletedAt).toBe(stamp)
  expect(old.topics[0].deletedAt).toBeUndefined()
  expect(full).toBe(1)
  concurrent = true
  clock++
  await save({ edits: [{ op: 'setArchived', id: 't', archived: false }], updates: { 'topic:t': meta } })
  expect((await readCatalog()).topics.map((t) => [t.id, t.deletedAt])).toEqual([
    ['t', undefined],
    ['t2', undefined]
  ])
  expect(full).toBe(2)
})
