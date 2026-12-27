import * as z from 'zod'

import { OrderBatchRequestSchema, OrderRequestSchema } from '@shared/data/api/schemas/_endpointHelpers'
import { CreateGroupSchema, ListGroupsQuerySchema, UpdateGroupSchema } from '@shared/data/api/schemas/groups'
import { CreatePinSchema, ListPinsQuerySchema } from '@shared/data/api/schemas/pins'
import {
  CreateTagSchema,
  SetTagEntitiesSchema,
  SyncEntityTagsSchema,
  UpdateTagSchema
} from '@shared/data/api/schemas/tags'
import type { DataRequest } from '@shared/data/api/types'
import type { Assistant } from '@shared/data/types/assistant'
import type { Tag } from '@shared/data/types/tag'
import type { Topic } from '@shared/data/types/topic'

import type { Bridge } from '../contract'
import {
  type BoundTag,
  type Binding,
  type Catalog,
  assistantMeta,
  iso,
  position,
  requireRow,
  save,
  topicMeta
} from './state'

export function changed(bridge: Bridge, topics: string[] = [], assistants: string[] = []) {
  if (topics.length)
    bridge.changed([
      { endpoint: '/topics', kind: 'membership', entityIds: topics },
      { endpoint: '/topics', kind: 'order', dimension: 'lastActivityAt', entityIds: topics },
      { endpoint: '/topics/:id', entityIds: topics },
      { endpoint: '/topics/latest' },
      { endpoint: '/search/entities' },
      { endpoint: '/search/contents' },
      { endpoint: '/assistants/:id/artifacts', kind: 'membership' }
    ])
  if (assistants.length)
    bridge.changed([
      { endpoint: '/assistants', kind: 'membership', entityIds: assistants },
      { endpoint: '/assistants/:id', entityIds: assistants },
      { endpoint: '/search/entities' },
      { endpoint: '/assistants/:id/stats', entityIds: assistants }
    ])
}

function pinsChanged(bridge: Bridge) {
  bridge.changed([
    { endpoint: '/pins', kind: 'membership' },
    { endpoint: '/assistants', kind: 'order', dimension: 'pinned' },
    { endpoint: '/topics', kind: 'order', dimension: 'pinned' }
  ])
}

export async function reorder(
  bridge: Bridge,
  db: Catalog,
  bucket: 'assistants' | 'topics' | 'groups' | 'pins',
  id: string,
  body: unknown
) {
  const moves =
    id === 'order:batch' ? OrderBatchRequestSchema.parse(body).moves : [{ id, anchor: OrderRequestSchema.parse(body) }]
  const updates: Record<string, unknown> = {}
  const items = [...db[bucket]].filter((row) => !('deletedAt' in row && row.deletedAt))
  for (const move of moves) {
    const row = requireRow(items, move.id)
    const peers = items.filter(
      (item) => !('entityType' in row) || ('entityType' in item && item.entityType === row.entityType)
    )
    row.orderKey = position(peers, move.anchor, row.id)
    row.updatedAt = iso()
    updates[bucket.slice(0, -1) + ':' + row.id] =
      bucket === 'assistants' ? assistantMeta(row as Assistant) : bucket === 'topics' ? topicMeta(row as Topic) : row
  }
  await save({ updates })
  bridge.changed([
    {
      endpoint: ('/' + bucket) as '/topics' | '/assistants' | '/groups' | '/pins',
      kind: 'order',
      dimension: 'orderKey'
    }
  ])
  if (bucket === 'pins') pinsChanged(bridge)
}

export async function groupsOrPins(
  bridge: Bridge,
  db: Catalog,
  req: DataRequest,
  bucket: 'groups' | 'pins',
  id?: string
) {
  const groups = bucket === 'groups'
  const rows = [...db[bucket]]
  const key = bucket.slice(0, -1) + ':'
  if (!id && req.method === 'GET') {
    const query = (groups ? ListGroupsQuerySchema : ListPinsQuerySchema).parse(req.params)
    return rows.filter((row) => row.entityType === query.entityType)
  }
  if (!id && req.method === 'POST') {
    const fields = groups
      ? CreateGroupSchema.parse(req.body)
      : CreatePinSchema.extend({
          entityId: CreatePinSchema.shape.entityId.or(z.literal('default'))
        }).parse(req.body)
    const peers = rows.filter((r) => r.entityType === fields.entityType)
    if ('entityId' in fields) {
      const existing = peers.find((p) => 'entityId' in p && p.entityId === fields.entityId)
      if (existing) return existing
      if (fields.entityType === 'assistant') requireRow(db.assistants, fields.entityId)
      if (fields.entityType === 'topic') requireRow(db.topics, fields.entityId)
    } else if (peers.some((g) => 'name' in g && g.name === fields.name)) throw new Error('分组名称已存在')
    const now = iso()
    const row = {
      ...fields,
      id: crypto.randomUUID(),
      orderKey: position(peers, { position: 'last' }),
      createdAt: now,
      updatedAt: now
    }
    await save({ updates: { [key + row.id]: row } })
    if (groups) bridge.changed([{ endpoint: '/groups', kind: 'membership' }])
    else pinsChanged(bridge)
    return row
  }
  if (!id) throw new Error('缺少记录 ID')
  const row = requireRow(rows, id)
  if (req.method === 'GET') return row
  if (groups && req.method === 'PATCH') {
    const fields = UpdateGroupSchema.parse(req.body)
    if (db.groups.some((g) => g.entityType === row.entityType && g.id !== id && g.name === fields.name))
      throw new Error('分组名称已存在')
    const group = { ...row, ...fields, updatedAt: iso() }
    await save({ updates: { [key + id]: group } })
    bridge.changed([
      { endpoint: '/groups', kind: 'projection', entityIds: [id] },
      { endpoint: '/groups/:id', routeParams: { id } }
    ])
    return group
  }
  if (req.method !== 'DELETE') throw new Error('不支持此项修改')
  const affected = groups ? db.assistants.filter((a) => a.groupId === id) : []
  const updates = Object.fromEntries(
    affected.map((a) => ['assistant:' + a.id, { ...assistantMeta(a), groupId: null, updatedAt: iso() }])
  )
  await save({ updates, deletions: [key + id] })
  if (groups) {
    bridge.changed([{ endpoint: '/groups', kind: 'membership' }])
    changed(
      bridge,
      [],
      affected.map((a) => a.id)
    )
  } else pinsChanged(bridge)
  return undefined
}

function tag({ entities, ...row }: BoundTag): Tag {
  return row
}

const same = (a: Binding, b: Binding) => a.entityId === b.entityId && a.entityType === b.entityType
export async function tags(
  bridge: Bridge,
  db: Catalog,
  req: DataRequest,
  id?: string,
  type?: string,
  entityId?: string
) {
  const updates: Record<string, BoundTag> = {}
  const deletions: string[] = []
  let result: Tag | undefined
  if (id === 'entities' && type && entityId) {
    const ref = { entityType: type, entityId } as Binding
    if (req.method === 'GET') return db.tags.filter((r) => r.entities.some((e) => same(e, ref))).map(tag)
    if (req.method !== 'PUT') throw new Error('不支持此项操作')
    const { tagIds } = SyncEntityTagsSchema.parse(req.body)
    for (const key of tagIds) requireRow(db.tags, key)
    for (const item of db.tags) {
      if (item.entities.some((e) => same(e, ref)) === tagIds.includes(item.id)) continue
      updates['tag:' + item.id] = {
        ...item,
        entities: tagIds.includes(item.id) ? [...item.entities, ref] : item.entities.filter((e) => !same(e, ref))
      }
    }
  } else {
    const prior = id ? requireRow(db.tags, id) : undefined
    if (req.method === 'GET') return prior ? tag(prior) : db.tags.map(tag)
    if (prior && req.method === 'PUT' && type === 'entities') {
      const fields = SetTagEntitiesSchema.parse(req.body)
      updates['tag:' + id] = { ...prior, ...fields }
    } else if (prior && req.method === 'DELETE') deletions.push('tag:' + id)
    else if ((prior && req.method === 'PATCH') || (!prior && req.method === 'POST')) {
      const fields = (prior ? UpdateTagSchema : CreateTagSchema).parse(req.body)
      if (db.tags.some((t) => t.name === fields.name && t.id !== id)) throw new Error('标签名称已存在')
      const now = iso()
      const item: BoundTag = {
        ...prior,
        id: id ?? crypto.randomUUID(),
        name: fields.name ?? prior!.name,
        color: fields.color === undefined ? (prior?.color ?? null) : fields.color,
        createdAt: prior?.createdAt ?? now,
        updatedAt: now,
        entities: prior?.entities ?? []
      }
      updates['tag:' + item.id] = item
      result = tag(item)
    } else throw new Error('不支持此项操作')
  }
  await save({ updates, deletions })
  bridge.changed([
    { endpoint: '/tags', kind: 'membership' },
    { endpoint: '/tags/entities/:entityType/:entityId', kind: 'membership' }
  ])
  return result
}
