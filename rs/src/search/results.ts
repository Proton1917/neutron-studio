import { useEffect } from 'react'

import type { LibraryIndex } from '../library/Library'
import type { Assistant, Topic } from '../types'

export interface SearchHit {
  topicId: string
  messageId: string | null
  role: 'assistant' | 'user' | null
  createdAt: number
  snippet: string
}

export const times = {
  any: '不限时间',
  today: '今天',
  week: '最近 1 周',
  month: '最近 1 个月',
  quarter: '最近 3 个月'
}

export function startTime(range: keyof typeof times) {
  if (range === 'any') return 0
  const date = new Date()
  if (range === 'today') return date.setHours(0, 0, 0, 0)
  if (range === 'week') return date.setDate(date.getDate() - 7)
  const day = date.getDate()
  date.setMonth(date.getMonth() - (range === 'month' ? 1 : 3) + 1, 0)
  return date.setDate(Math.min(day, date.getDate()))
}

const recentKey = 'rs.search.recent'

function recentIds(topicId?: string | null) {
  const saved = window.localStorage.getItem(recentKey)?.split('\n') ?? []
  return topicId ? [topicId, ...saved.filter((id) => id !== topicId)].slice(0, 20) : saved
}

export function useRecentTopic(topicId?: string | null) {
  useEffect(() => {
    if (topicId) window.localStorage.setItem(recentKey, recentIds(topicId).join('\n'))
  }, [topicId])
}

export type Scope = 'all' | 'messages'
export type Filter = 'all' | 'topic' | 'assistant'
export type MessageHit = SearchHit & { messageId: string }

export type Row = {
  id: string
  heading?: string
} & (
  | { kind: 'topic'; topic: Topic; name?: string }
  | { kind: 'assistant'; assistant: Assistant }
  | { kind: 'message'; topic: Topic; hit: MessageHit; count?: number }
  | { kind: 'expand'; label: string }
  | { kind: 'messages' }
  | { kind: 'page'; count: number }
)

interface ResultOptions {
  library: LibraryIndex
  query: string
  hits: SearchHit[]
  scope: Scope
  filter: Filter
  since: number
  expanded: Set<string>
  limit: number
}

export function searchRows({ library, query, hits, scope, filter, since, expanded, limit }: ResultOptions) {
  const rows: Row[] = []
  const topics = new Map(library.topics.map((t) => [t.id, t]))
  const names = new Map(library.assistants.map((a) => [a.id, a.name]))
  function addTopic(topic: Topic) {
    rows.push({ kind: 'topic', id: 'topic-' + topic.id, topic, name: names.get(topic.assistantId) })
  }
  if (!query) {
    for (const id of recentIds(library.topicId)) {
      const topic = topics.get(id)
      if (topic) addTopic(topic)
      if (rows.length === 6) break
    }
    if (rows.length) rows[0].heading = '最近 · ' + rows.length
    return rows
  }

  const all = scope === 'all'
  const matches: Topic[] = []
  const messages: MessageHit[] = []
  for (const item of hits) {
    const topic = topics.get(item.topicId)
    if (!topic || item.createdAt < since) continue
    if (!item.messageId) matches.push(topic)
    else if (!all || filter === 'all') messages.push({ ...item, messageId: item.messageId })
  }

  if (all && filter !== 'assistant' && matches.length) {
    const shown = filter === 'all' && !expanded.has('topics') ? matches.slice(0, 5) : matches
    shown.forEach(addTopic)
    rows[0].heading = '对话 · ' + matches.length
    if (shown.length < matches.length) {
      rows.push({ kind: 'expand', id: 'topics', label: '查看更多 ' + (matches.length - shown.length) + ' 条' })
    }
  }

  if (messages.length) {
    messages.sort((a, b) => b.createdAt - a.createdAt)
    const groups = new Map<string, MessageHit[]>()
    const visible = messages.slice(0, all ? 5 : limit)
    for (const item of visible) {
      const group = groups.get(item.topicId)
      if (group) group.push(item)
      else groups.set(item.topicId, [item])
    }
    const first = rows.length
    for (const [id, group] of groups) {
      const topic = topics.get(id)!
      const ordered = group.reverse()
      const shown = all || expanded.has(id) ? ordered : ordered.slice(0, 3)
      shown.forEach((hit, index) =>
        rows.push({
          kind: 'message',
          id: 'message-' + hit.messageId,
          topic,
          hit,
          count: index === 0 ? group.length : undefined
        })
      )
      if (shown.length < group.length) {
        rows.push({ kind: 'expand', id, label: '查看更多 ' + (group.length - shown.length) + ' 条结果' })
      }
    }
    if (all) {
      rows[first].heading = '消息 · ' + visible.length
      rows.push({ kind: 'messages', id: 'messages' })
    } else if (messages.length > limit) {
      rows.push({ kind: 'page', id: 'page', count: Math.min(50, messages.length - limit) })
    }
  }

  if (all && filter !== 'topic') {
    const needle = query.toLowerCase()
    const first = rows.length
    for (const assistant of library.assistants) {
      if (assistant.createdAt >= since && assistant.name.toLowerCase().includes(needle)) {
        rows.push({ kind: 'assistant', id: 'assistant-' + assistant.id, assistant })
      }
    }
    if (first < rows.length) rows[first].heading = '助手 · ' + (rows.length - first)
  }
  return rows
}
