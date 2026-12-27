import { invoke } from '@tauri-apps/api/core'
import * as z from 'zod'

import { DataApiErrorFactory } from '@shared/data/api/errors'
import {
  ListNotificationsQuerySchema,
  ReadConversationNotificationsSchema,
  ReadNotificationSchema
} from '@shared/data/api/schemas/notifications'
import type { NotificationRecord } from '@shared/data/types/notification'
import { Sequencer } from '@shared/utils/async/Sequencer'

import { asNumericKey, encodeCursor, parseCursor } from '../../../src/main/data/services/utils/keysetCursor'
import type { Message } from '../../src/types'
import type { Bridge } from '../contract'
import { list, patch } from '../records'

const retention = 30 * 86400_000
const scope = 'notifications'
const sentences = new Intl.Segmenter(undefined, { granularity: 'sentence' })
type Event = Omit<NotificationRecord, 'id' | 'dismissedAt' | 'readAt'>
type Filter = (row: NotificationRecord) => boolean

function visible(record: NotificationRecord) {
  return record.dismissedAt === null && record.createdAt > Date.now() - retention
}

function topic(record: NotificationRecord) {
  return record.target?.kind === 'conversation' && record.target.conversationType === 'assistant'
    ? record.target.conversationId
    : undefined
}

// Keep the text in the message store. Editing or deleting a reply also changes its preview.
export async function preview(record: NotificationRecord, answer?: Message): Promise<NotificationRecord> {
  const target = record.target
  if (record.kind !== 'task-completion' || target?.kind !== 'conversation' || !target.messageId) return record
  const row =
    answer ??
    (await invoke<Message>('message_data', { request: { kind: 'one', id: target.messageId } }).catch(() => null))
  if (!row || row.topicId !== target.conversationId || row.role !== 'assistant') return record
  const text = row.segments
    .flatMap((part) => (part.kind === 'text' ? part.text : []))
    .join('\n')
    .replace(/```[\s\S]*?```|`[^`\n]*`|[ \t]?\[cite:[\w-]+\]/g, (token) => (token.startsWith('`') ? token : ''))
    .trim()
  const replyPreview =
    sentences
      .segment(text)
      .containing(text.length - 1)
      ?.segment.trim() ?? ''
  return {
    ...record,
    target: { ...target, replyPreview },
    message:
      replyPreview && record.title === record.message
        ? replyPreview
        : replyPreview
          ? record.message + '\n' + replyPreview
          : record.message
  }
}

export class History {
  private rows = new Map<string, NotificationRecord>()
  private writes = new Sequencer()

  constructor(private bridge: Bridge) {}

  async load() {
    const values = await list<NotificationRecord>(scope)
    this.rows = new Map(Object.entries(values))
    const cutoff = Date.now() - retention
    await this.purge((record) => record.createdAt <= cutoff)
  }

  private async save(records: NotificationRecord[], removals: string[] = []) {
    if (!records.length && !removals.length) return
    await patch(scope, Object.fromEntries(records.map((row) => [row.id, row])), removals)
    for (const row of records) this.rows.set(row.id, row)
    for (const id of removals) this.rows.delete(id)
    this.bridge.changed([
      { endpoint: '/notifications', kind: 'membership' },
      { endpoint: '/notifications/unread-count' },
      { endpoint: '/notifications/:id' }
    ])
  }

  add(event: Event, read = false) {
    return this.writes.queue(async () => {
      if (event.createdAt <= Date.now() - retention) return
      for (const row of this.rows.values()) if (row.eventKey === event.eventKey) return
      const record = { ...event, id: crypto.randomUUID(), readAt: read ? Date.now() : null, dismissedAt: null }
      await this.save([record])
      return record
    })
  }

  private purge(matches: Filter) {
    return this.writes.queue(() =>
      this.save(
        [],
        [...this.rows.values()].filter(matches).map((row) => row.id)
      )
    )
  }

  purgeTopics(ids: string[]) {
    const deleted = new Set(ids)
    return this.purge((row) => deleted.has(topic(row) ?? ''))
  }

  private update(matches: Filter, dismiss = false) {
    return this.writes.queue(() => {
      const now = Date.now()
      return this.save(
        [...this.rows.values()]
          .filter((row) => visible(row) && (dismiss || row.readAt === null) && matches(row))
          .map((row) => (dismiss ? { ...row, dismissedAt: now } : { ...row, readAt: now }))
      )
    })
  }

  private get(id: string) {
    const record = this.rows.get(id)
    if (!record || !visible(record)) throw DataApiErrorFactory.notFound('Notification', id)
    return record
  }

  async activate(id: string) {
    const record = this.get(id)
    await this.update((row) => row.id === id)
    return record.target
  }

  install() {
    this.bridge.data(/^\/notifications(?:\/([^/]+))?$/, async ({ method, params, body }, [, id]) => {
      if (!id && method === 'GET') {
        const { category, cursor: token, limit } = ListNotificationsQuerySchema.parse(params ?? {})
        const cursor = parseCursor(token, asNumericKey)
        const rows = [...this.rows.values()]
          .filter(
            (row) =>
              visible(row) &&
              (!category || row.category === category) &&
              (!cursor || row.createdAt < cursor.key || (row.createdAt === cursor.key && row.id < cursor.id))
          )
          .sort((a, b) => b.createdAt - a.createdAt || b.id.localeCompare(a.id))
        const items = await Promise.all(rows.slice(0, limit).map((row) => preview(row)))
        const last = items.at(-1)
        return { items, nextCursor: rows.length > limit && last ? encodeCursor(last.createdAt, last.id) : undefined }
      }
      if (id === 'unread-count' && method === 'GET') {
        return { count: [...this.rows.values()].filter((row) => visible(row) && row.readAt === null).length }
      }
      if (id === 'read-all' && method === 'POST') return this.update(() => true)
      if (id === 'read-conversation' && method === 'POST') {
        const input = ReadConversationNotificationsSchema.parse(body)
        return this.update(
          (row) =>
            row.target?.kind === 'conversation' &&
            row.target.conversationId === input.conversationId &&
            row.target.conversationType === input.conversationType
        )
      }
      z.uuid().parse(id)
      if (method === 'GET') return preview(this.get(id))
      if (method === 'PATCH') {
        ReadNotificationSchema.parse(body)
        return this.update((row) => row.id === id)
      }
      if (method === 'DELETE') return this.update((row) => row.id === id, true)
      throw new Error('不支持此通知操作。')
    })
  }
}
