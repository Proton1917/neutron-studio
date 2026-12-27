// @vitest-environment jsdom
import { describe, expect, it } from 'vitest'

import { DEFAULT_ASSISTANT_SEED } from '@shared/data/presets/defaultAssistant'

import { listAssistants, listTopics, latest, archives } from './queries'
import { position, type Catalog } from './state'

const stamp = '2026-12-10T12:00:00.000Z'
const assistant = {
  ...DEFAULT_ASSISTANT_SEED,
  modelName: null,
  groupId: null,
  mcpServerIds: [],
  knowledgeBaseIds: [],
  createdAt: stamp,
  updatedAt: stamp
}
const topic = { createdAt: stamp, updatedAt: stamp, isNameManuallyEdited: false, lastActivityAt: stamp }
function fixture(): Catalog {
  return {
    assistants: [
      { ...assistant, id: 'math', name: '数学家', orderKey: 'a0', description: '100%_OK' },
      { ...assistant, id: 'old', name: '测试', orderKey: 'a1', deletedAt: stamp }
    ],
    topics: [
      { ...topic, id: 'pinned', orderKey: 'a2', assistantId: 'math', name: '置顶' },
      { ...topic, id: 'alpha', orderKey: 'a0', assistantId: 'math', name: '同名' },
      {
        ...topic,
        id: 'beta',
        orderKey: 'a1',
        assistantId: 'math',
        name: '同名',
        lastActivityAt: '2026-12-11T12:00:00.000Z'
      },
      { ...topic, id: 'loose', orderKey: 'a3', assistantId: 'old', name: '未关联' },
      { ...topic, id: 'archived', orderKey: 'a4', assistantId: 'math', name: '已归档', deletedAt: stamp }
    ],
    pins: [{ entityType: 'topic', entityId: 'pinned', id: 'pin', orderKey: 'a0', createdAt: stamp, updatedAt: stamp }],
    groups: [],
    tags: [],
    prompts: [],
    bindings: {}
  }
}

describe('原版对话列表', () => {
  it('置顶优先不改变最近话题，按助手过滤时归档助手的对话属于未关联', () => {
    const db = fixture()
    expect(listTopics(db, {}).items[0].id).toBe('pinned')
    expect(latest(db, {}).topic?.id).toBe('beta')
    expect(latest(db, { assistantId: 'unlinked' }).topic?.id).toBe('loose')
    expect(latest(db, { assistantId: 'old' }).topic).toBeNull()
  })
  it('翻页跨过置顶分区后，即使上一页的同名话题被删除仍能继续', () => {
    const db = fixture()
    const first = listTopics(db, { limit: 2, sortBy: 'name', sortOrder: 'asc' })
    expect(first.items.map((t) => t.id)).toEqual(['pinned', 'alpha'])
    db.topics = db.topics.filter((t) => t.id !== 'alpha')
    expect(
      listTopics(db, { limit: 2, sortBy: 'name', sortOrder: 'asc', cursor: first.nextCursor }).items.map((t) => t.id)
    ).toEqual(['beta', 'loose'])
  })
  it('归档同时间戳的助手和话题不会漏项，恢复前仍能认出所属助手', () => {
    const db = fixture()
    const page = archives(db, { limit: 1 })
    expect(page.items[0].id).toBe('assistants:old')
    expect(archives(db, { limit: 1, cursor: page.nextCursor }).items).toMatchObject([
      { id: 'topics:archived', parentName: '数学家' }
    ])
    expect(listTopics(db, { inTrash: true }).items.map((t) => t.id)).toEqual(['archived'])
  })
  it('助手搜索保留字面量和原始分页，失效的移动目标不能重排', () => {
    const db = fixture()
    expect(listAssistants(db, { search: '%_ok' })).toMatchObject({ items: [{ id: 'math' }], page: 1, total: 1 })
    expect(listAssistants(db, { search: '%_任意' }).total).toBe(0)
    expect(() => position(db.topics, { after: 'beta' }, 'beta')).toThrow()
    const key = position(db.topics, { before: 'beta' }, 'pinned')
    expect(key > 'a0' && key < 'a1').toBe(true)
  })
})

it('逐页读取跨越置顶区，切换排序、改名、归档及恢复后不复用旧位置', () => {
  const db = fixture()
  const page = (cursor?: string) => listTopics(db, { limit: 1, cursor })
  const first = page()
  expect(first.items[0].id).toBe('pinned')
  expect(first.nextCursor).toBe('entity:')
  first.items[0].name = '未提交的修改'
  expect(page().items[0].name).toBe('置顶')
  const second = page(first.nextCursor)
  expect(second.items[0].id).toBe('alpha')
  expect(page(second.nextCursor).items[0].id).toBe('beta')
  expect(listTopics(db, { sortBy: 'lastActivityAt' }).items.map((t) => t.id)).toEqual([
    'pinned',
    'beta',
    'alpha',
    'loose'
  ])
  db.topics = db.topics.map((t) => (t.id === 'alpha' ? { ...t, name: '百分数%: 题', deletedAt: stamp } : t))
  expect(listTopics(db, { inTrash: true, q: '%:' }).items.map((t) => t.id)).toEqual(['alpha'])
  expect(page(first.nextCursor).items[0].id).toBe('beta')
  db.topics = db.topics.map((t) => (t.id === 'alpha' ? { ...t, deletedAt: undefined } : t))
  db.pins = []
  const restored = listTopics(db, { ids: ['pinned', 'alpha'], limit: 1 })
  expect(restored.items[0].name).toBe('百分数%: 题')
  expect(listTopics(db, { cursor: restored.nextCursor, ids: ['pinned', 'alpha'] }).items.map((t) => t.id)).toEqual([
    'pinned'
  ])
})
