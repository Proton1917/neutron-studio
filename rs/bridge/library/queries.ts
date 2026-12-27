import type { ArchiveEntry } from '@shared/data/api/schemas/archives'
import { ListArchivesQuerySchema } from '@shared/data/api/schemas/archives'
import { ListAssistantsQuerySchema } from '@shared/data/api/schemas/assistants'
import { LatestTopicQuerySchema, ListTopicsQuerySchema } from '@shared/data/api/schemas/topics'
import type { Topic } from '@shared/data/types/topic'

import { type Catalog, compare } from './state'

function pinKeys(db: Catalog, type: 'assistant' | 'topic') {
  return new Map(db.pins.filter((p) => p.entityType === type).map((p) => [p.entityId, p.orderKey]))
}

export function listAssistants(db: Catalog, params: unknown) {
  const q = ListAssistantsQuerySchema.parse(params ?? {})
  const key = q.sortBy ?? 'orderKey'
  const dir = (q.sortOrder ?? (key === 'orderKey' || key === 'name' ? 'asc' : 'desc')) === 'desc' ? -1 : 1
  const pins = pinKeys(db, 'assistant')
  const needle = q.search?.toLowerCase()
  const matches = db.assistants.filter(
    (a) =>
      Boolean(a.deletedAt) === Boolean(q.inTrash) &&
      (!q.ids || q.ids.includes(a.id)) &&
      (!q.id || q.id === a.id) &&
      (!q.groupId || a.groupId === q.groupId) &&
      (!q.updatedAtFrom || Date.parse(a.updatedAt) >= Date.parse(q.updatedAtFrom)) &&
      (!needle || a.name.toLowerCase().includes(needle) || a.description.toLowerCase().includes(needle))
  )
  matches.sort((a, b) => {
    const pin = key === 'updatedAt' ? 0 : compare(pins.get(a.id) ?? '~', pins.get(b.id) ?? '~')
    return pin || dir * compare(a[key], b[key]) || compare(a.id, b.id)
  })
  const offset = (q.page - 1) * q.limit
  return { items: matches.slice(offset, offset + q.limit), page: q.page, total: matches.length }
}

export function latest(db: Catalog, params: unknown) {
  const { assistantId } = LatestTopicQuerySchema.parse(params ?? {})
  const owners = new Set(db.assistants.filter((a) => !a.deletedAt).map((a) => a.id))
  let best: Topic | undefined
  for (const topic of db.topics) {
    if (topic.deletedAt) continue
    if (assistantId) {
      const linked = topic.assistantId && owners.has(topic.assistantId)
      if (assistantId === 'unlinked' ? linked : !linked || topic.assistantId !== assistantId) continue
    }
    if (
      !best ||
      topic.lastActivityAt > best.lastActivityAt ||
      (topic.lastActivityAt === best.lastActivityAt && topic.id < best.id)
    )
      best = topic
  }
  return { topic: best ? { ...best } : null }
}

// One order per immutable catalog. A replacement topic array invalidates all cursors' cached positions.
const orders = new WeakMap<
  Topic[],
  {
    signature: string
    pins: Catalog['pins']
    rows: Topic[]
    section: (t: Topic) => string | undefined
    sort: (a: string, b: string) => number
  }
>()

export function listTopics(db: Catalog, params: unknown) {
  const q = ListTopicsQuerySchema.parse(params ?? {})
  const key = q.sortBy ?? 'orderKey'
  const dir = (q.sortOrder ?? (key === 'orderKey' ? 'asc' : 'desc')) === 'desc' ? -1 : 1
  const signature = JSON.stringify([key, dir, q.sortLocale, Boolean(q.inTrash)])
  let order = orders.get(db.topics)
  if (!order || order.signature !== signature || order.pins !== db.pins) {
    const pins = pinKeys(db, 'topic')
    const collator = key === 'name' && q.sortLocale ? new Intl.Collator(q.sortLocale) : null
    const sort = (a: string, b: string) => dir * (collator ? collator.compare(a, b) : compare(a, b))
    const section = (t: Topic) => (q.inTrash ? undefined : pins.get(t.id))
    const rows = db.topics
      .filter((t) => Boolean(t.deletedAt) === Boolean(q.inTrash))
      .sort((a, b) => {
        const left = section(a)
        const right = section(b)
        if (left || right) return compare(left ?? '~', right ?? '~') || compare(a.id, b.id)
        return sort(a[key], b[key]) || compare(a.id, b.id)
      })
    order = { signature, pins: db.pins, rows, section, sort }
    orders.set(db.topics, order)
  }

  const { rows, section, sort } = order
  const cursor = q.cursor?.match(/^(pin|entity):(.+):([^:]+)$/)
  let start = 0
  if (cursor || q.cursor === 'entity:') {
    const boundary = cursor ? decodeURIComponent(cursor[2]) : ''
    let end = rows.length
    while (start < end) {
      const mid = (start + end) >>> 1
      const row = rows[mid]
      const pin = section(row)
      let after: boolean
      if (!cursor) after = !pin
      else if (cursor[1] === 'pin') after = !pin || (compare(pin, boundary) || compare(row.id, cursor[3])) > 0
      else after = !pin && (sort(row[key], boundary) || compare(row.id, cursor[3])) > 0
      if (after) end = mid
      else start = mid + 1
    }
  }
  const limit = q.limit ?? 50
  const needle = q.q?.trim().toLowerCase()
  const ids = q.ids && new Set(q.ids)
  const items: Topic[] = []
  for (let i = start; i < rows.length; i++) {
    const t = rows[i]
    if ((ids && !ids.has(t.id)) || (needle && !t.name.toLowerCase().includes(needle))) continue
    if (items.length === limit) {
      const last = items[limit - 1]
      const pin = section(last)
      const nextCursor = pin
        ? section(t)
          ? 'pin:' + pin + ':' + last.id
          : 'entity:'
        : 'entity:' + encodeURIComponent(last[key]) + ':' + last.id
      return { items, nextCursor }
    }
    items.push({ ...t })
  }
  return { items }
}

export function archives(db: Catalog, params: unknown, external: ArchiveEntry[] = []) {
  const query = ListArchivesQuerySchema.parse(params ?? {})
  const names = new Map(db.assistants.map((a) => [a.id, a.name]))
  const cursor = query.cursor?.match(/^(\d+):(.+)$/)
  const rows: ArchiveEntry[] = external.filter(
    (row) =>
      (!query.domain || query.domain === row.domain) &&
      (!cursor || row.deletedAt < Number(cursor[1]) || (row.deletedAt === Number(cursor[1]) && row.id > cursor[2]))
  )
  for (const domain of ['topics', 'assistants'] as const) {
    if (query.domain && query.domain !== domain) continue
    for (const row of db[domain]) {
      if (!row.deletedAt) continue
      const deletedAt = Date.parse(row.deletedAt)
      const id = domain + ':' + row.id
      if (cursor && (deletedAt > Number(cursor[1]) || (deletedAt === Number(cursor[1]) && id <= cursor[2]))) continue
      rows.push({
        id,
        entityId: row.id,
        name: row.name,
        domain,
        deletedAt,
        parentName: 'assistantId' in row && row.assistantId ? (names.get(row.assistantId) ?? null) : null
      })
    }
  }
  rows.sort((a, b) => b.deletedAt - a.deletedAt || compare(a.id, b.id))
  const items = rows.slice(0, query.limit)
  const last = items.at(-1)
  return { items, nextCursor: last && rows.length > items.length ? last.deletedAt + ':' + last.id : undefined }
}
