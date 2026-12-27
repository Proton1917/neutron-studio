import { invoke } from '@tauri-apps/api/core'

import {
  ContentSearchQuerySchema,
  EntitySearchQuerySchema,
  type EntitySearchGroup,
  type TopicMessageContentSearchItem
} from '@shared/data/api/schemas/search'

import type { DataHandler } from '../contract'
import { readCatalog } from '../library/state'

interface Hit {
  messageId: string
  topicId: string
  role: 'user' | 'assistant' | null
  snippet: string
  createdAt: number
}

export const search: DataHandler = async ({ method, params }, [, scope]) => {
  if (method !== 'GET') throw new Error('搜索接口只支持读取')
  if (scope === 'entities') {
    const { q, types, limitPerType = 50, updatedAtFrom } = EntitySearchQuerySchema.parse(params)
    const { assistants, topics } = await readCatalog()
    const needle = q.toLowerCase()
    const matches = (name: string, date: string) =>
      (!updatedAtFrom || Date.parse(date) >= Date.parse(updatedAtFrom)) && name.toLowerCase().includes(needle)
    const active = assistants.filter((a) => !a.deletedAt)
    const groups: EntitySearchGroup[] = []
    if (!types || types.includes('assistant')) {
      const items = active
        .filter((a) => matches(a.name, a.updatedAt))
        .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || a.id.localeCompare(b.id))
        .slice(0, limitPerType)
        .map((a) => ({
          type: 'assistant' as const,
          id: a.id,
          title: a.name,
          subtitle: a.description || undefined,
          emoji: a.emoji,
          updatedAt: a.updatedAt,
          target: { assistantId: a.id }
        }))
      groups.push({ type: 'assistant', items })
    }
    if (!types || types.includes('topic')) {
      const names = new Map(active.map((a) => [a.id, a.name]))
      const items = topics
        .filter((t) => !t.deletedAt && matches(t.name, t.updatedAt))
        .sort((a, b) => b.lastActivityAt.localeCompare(a.lastActivityAt) || a.id.localeCompare(b.id))
        .slice(0, limitPerType)
        .map((t) => ({
          type: 'topic' as const,
          id: t.id,
          title: t.name,
          subtitle: t.assistantId && names.get(t.assistantId),
          lastActivityAt: t.lastActivityAt,
          target: { topicId: t.id, assistantId: t.assistantId }
        }))
      groups.push({ type: 'topic', items })
    }
    return { query: q, groups }
  }

  const { q, cursors, filters, limitPerSource = 50, createdAtFrom } = ContentSearchQuerySchema.parse(params)
  const page = {
    limit: limitPerSource,
    topicId: filters?.['topic-message']?.topicId,
    cursor: cursors?.['topic-message'],
    createdAtFrom: createdAtFrom ? Date.parse(createdAtFrom) : 0
  }
  const [hits, catalog] = await Promise.all([invoke<Hit[]>('library_search', { query: q, page }), readCatalog()])
  const topics = new Map(catalog.topics.filter((t) => !t.deletedAt).map((t) => [t.id, t]))
  const items: TopicMessageContentSearchItem[] = []
  for (const hit of hits.slice(0, limitPerSource)) {
    const topic = topics.get(hit.topicId)
    if (!topic) throw new Error('消息搜索结果已更新，请重新搜索')
    items.push({
      messageId: hit.messageId,
      topicId: topic.id,
      topicName: topic.name,
      topicAssistantId: topic.assistantId,
      topicCreatedAt: topic.createdAt,
      topicUpdatedAt: topic.updatedAt,
      snippet: hit.snippet,
      createdAt: new Date(hit.createdAt).toISOString(),
      role: hit.role ?? undefined
    })
  }
  const nextCursor = hits.length > limitPerSource ? items.at(-1)?.messageId : undefined
  return { query: q, groups: [{ sourceType: 'topic-message', items, nextCursor }] }
}
